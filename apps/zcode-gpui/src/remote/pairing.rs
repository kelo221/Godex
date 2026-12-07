//! Desktop pairing state: the one valid pairing token, the single paired
//! phone (stored as the SHA-256 of its device token and the pinned SHA-256
//! of its TLS client certificate) and the per-IP limits on failed attempts.
//! Shared between listener threads and the Settings page behind one mutex;
//! `AppState`'s gateway owns it.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(crate) const PAIRING_TOKEN_TTL: Duration = Duration::from_secs(5 * 60);
const FAILURE_WINDOW: Duration = Duration::from_secs(60);
const MAX_FAILURES: usize = 5;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairedDevice {
    pub name: String,
    pub token_sha256: String,
    pub paired_at_ms: u64,
    /// SHA-256 of the phone's TLS client certificate, taken from the pairing
    /// socket. `None` for a phone paired before pinning: it must pair again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_cert_sha256: Option<String>,
}

/// Why an `auth` was refused; the value is the wire error code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthRefusal {
    /// Unknown device token, or the right token from another certificate.
    Unauthorized,
    /// The right token for a device stored before pinning.
    RepairRequired,
}

impl AuthRefusal {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::RepairRequired => "repair_required",
        }
    }
}

/// Failed `pair` and `auth` attempts are limited separately, so a phone
/// stuck on `repair_required` cannot lock out its own re-pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Attempt {
    Pair,
    Auth,
}

/// `phone-remote.json` in the data dir.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PairingFile {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub device: Option<PairedDevice>,
    /// Accept phone sockets on the tailnet address (100.64.0.0/10). Off by
    /// default: it widens who can reach the port.
    #[serde(default)]
    pub allow_tailscale: bool,
}

pub(crate) struct PairingStore {
    path: Option<PathBuf>,
    pub(crate) file: PairingFile,
    /// The newest pairing token; issuing another one replaces it.
    pending: Option<(String, Instant)>,
    failures: HashMap<(IpAddr, Attempt), Vec<Instant>>,
    /// Mirror of `file.allow_tailscale` for the accept loop, which must not
    /// take this store's lock. Written only by `load` and
    /// `set_allow_tailscale`.
    tailscale_flag: Arc<AtomicBool>,
    /// Bumped whenever the paired device changes, so sockets authenticated
    /// for an older device can be told apart.
    pub(crate) device_generation: u64,
}

pub(crate) fn random_token() -> String {
    use base64::Engine;
    let mut bytes = [0u8; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
        .expect("system random source");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Compare secrets without an early exit on the first differing byte. The
/// lengths are not secret here (hex digests, fixed-size tokens).
/// `black_box` keeps the optimiser from turning the fold into an early exit.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && std::hint::black_box(
            a.iter()
                .zip(b)
                .fold(0u8, |acc, (x, y)| std::hint::black_box(acc | (x ^ y))),
        ) == 0
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

impl PairingStore {
    pub(crate) fn path() -> PathBuf {
        crate::shared::data_paths::paths()
            .data_root()
            .join("phone-remote.json")
    }

    /// Load from `path`; a missing or unreadable file means "off, unpaired".
    pub(crate) fn load(path: Option<PathBuf>) -> Self {
        let file: PairingFile = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let tailscale_flag = Arc::new(AtomicBool::new(file.allow_tailscale));
        Self {
            path,
            file,
            pending: None,
            failures: HashMap::new(),
            tailscale_flag,
            device_generation: 0,
        }
    }

    fn save(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(&self.file).map_err(|e| e.to_string())?;
        crate::remote::write_file_atomic(path, &bytes, true)
    }

    /// Shared view of "Allow over Tailscale" for the accept loop.
    pub(crate) fn tailscale_flag(&self) -> Arc<AtomicBool> {
        self.tailscale_flag.clone()
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) -> Result<(), String> {
        self.file.enabled = enabled;
        self.save()
    }

    pub(crate) fn set_allow_tailscale(&mut self, allow: bool) -> Result<(), String> {
        self.file.allow_tailscale = allow;
        self.tailscale_flag.store(allow, Ordering::Relaxed);
        self.save()
    }

    /// A fresh single-use pairing token, valid for `PAIRING_TOKEN_TTL`.
    /// Only the newest link is valid: an older token stops working.
    pub(crate) fn issue_pairing_token(&mut self, now: Instant) -> String {
        let token = random_token();
        self.pending = Some((token.clone(), now));
        token
    }

    /// Invalidate the outstanding pairing link (gateway off, routes changed).
    pub(crate) fn clear_pending(&mut self) {
        self.pending = None;
    }

    /// Consume a pairing token. On success the phone replaces any previously
    /// paired device and its pin (`client_cert_sha256`, the fingerprint of
    /// the pairing socket's peer certificate), and its new device token is
    /// returned (only once).
    pub(crate) fn pair(
        &mut self,
        token: &str,
        device_name: &str,
        client_cert_sha256: &str,
        now: Instant,
    ) -> Option<String> {
        let valid = self.pending.as_ref().is_some_and(|(pending, issued)| {
            now.duration_since(*issued) < PAIRING_TOKEN_TTL
                && constant_time_eq(pending.as_bytes(), token.as_bytes())
        });
        if !valid {
            return None;
        }
        self.pending = None;
        let device_token = random_token();
        let name: String = device_name.chars().take(64).collect();
        self.file.device = Some(PairedDevice {
            name: if name.trim().is_empty() {
                "Phone".into()
            } else {
                name
            },
            token_sha256: sha256_hex(&device_token),
            paired_at_ms: now_ms(),
            client_cert_sha256: Some(client_cert_sha256.to_ascii_lowercase()),
        });
        self.device_generation += 1;
        if let Err(error) = self.save() {
            eprintln!("[zcode-gpui] could not save phone pairing: {error}");
        }
        Some(device_token)
    }

    /// `auth` needs both the device token and the pinned client certificate.
    pub(crate) fn verify(
        &self,
        device_token: &str,
        client_cert_sha256: &str,
    ) -> Result<(), AuthRefusal> {
        let Some(device) = &self.file.device else {
            return Err(AuthRefusal::Unauthorized);
        };
        let token_ok = constant_time_eq(
            device.token_sha256.as_bytes(),
            sha256_hex(device_token).as_bytes(),
        );
        // Both comparisons always run, so timing does not tell which failed.
        let pin_ok = device.client_cert_sha256.as_deref().map(|pin| {
            constant_time_eq(
                pin.as_bytes(),
                client_cert_sha256.to_ascii_lowercase().as_bytes(),
            )
        });
        match (token_ok, pin_ok) {
            (true, Some(true)) => Ok(()),
            (true, None) => Err(AuthRefusal::RepairRequired),
            _ => Err(AuthRefusal::Unauthorized),
        }
    }

    pub(crate) fn revoke(&mut self) -> Result<(), String> {
        self.file.device = None;
        self.pending = None;
        self.device_generation += 1;
        self.save()
    }

    /// False while `ip` has used up its failed attempts of this kind for
    /// the window. Expired entries are pruned on every call.
    pub(crate) fn allow_attempt(&mut self, ip: IpAddr, kind: Attempt, now: Instant) -> bool {
        self.failures.retain(|_, entries| {
            entries.retain(|at| now.duration_since(*at) < FAILURE_WINDOW);
            !entries.is_empty()
        });
        self.failures
            .get(&(ip, kind))
            .is_none_or(|entries| entries.len() < MAX_FAILURES)
    }

    pub(crate) fn record_failure(&mut self, ip: IpAddr, kind: Attempt, now: Instant) {
        self.failures.entry((ip, kind)).or_default().push(now);
    }

    /// A successful pairing from `ip` (a fresh one-time token shown on the
    /// desktop) forgives its failures, so the re-paired phone can `auth`
    /// at once instead of waiting out a `repair_required` burst.
    pub(crate) fn clear_failures(&mut self, ip: IpAddr) {
        self.failures.retain(|(failed_ip, _), _| *failed_ip != ip);
    }
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod tests;
