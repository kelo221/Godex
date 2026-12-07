//! Phone side: the stored pairing (`remote-pairing.json`), its file IO and
//! the order in which the desktop's routes are tried, last good first.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const PAIRING_FILE: &str = "remote-pairing.json";

/// Serialises every write of `remote-pairing.json` (save, forget, the
/// `lastGood` update), so a socket thread can never write back a pairing
/// that was forgotten or replaced meanwhile.
static PAIRING_IO: Mutex<()> = Mutex::new(());

fn pairing_io() -> MutexGuard<'static, ()> {
    PAIRING_IO
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `remote-pairing.json` in the phone's data dir (app-private storage).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteTarget {
    /// The first route; what older builds stored.
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub device_token: String,
    /// The desktop's addresses from the pairing link. Empty in files from
    /// before routes, which means `[host]`.
    #[serde(default)]
    pub routes: Vec<String>,
    /// The route that last completed `auth` with the pinned desktop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_good: Option<String>,
}

impl RemoteTarget {
    fn path_in(dir: &Path) -> PathBuf {
        dir.join(PAIRING_FILE)
    }

    pub(super) fn app_dir() -> PathBuf {
        crate::shared::data_paths::paths().data_root()
    }

    pub(crate) fn load() -> Option<Self> {
        Self::load_in(&Self::app_dir())
    }

    pub(super) fn load_in(dir: &Path) -> Option<Self> {
        let bytes = std::fs::read(Self::path_in(dir)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub(crate) fn save(&self) -> Result<(), String> {
        self.save_in(&Self::app_dir())
    }

    pub(crate) fn save_in(&self, dir: &Path) -> Result<(), String> {
        let _io = pairing_io();
        self.write_in(dir)
    }

    /// Caller holds `PAIRING_IO`.
    fn write_in(&self, dir: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        crate::remote::write_file_atomic(&Self::path_in(dir), &bytes, true)
    }

    pub(crate) fn forget() {
        Self::forget_in(&Self::app_dir());
    }

    pub(crate) fn forget_in(dir: &Path) {
        let _io = pairing_io();
        let _ = std::fs::remove_file(Self::path_in(dir));
    }

    pub(super) fn same_pairing(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint && self.device_token == other.device_token
    }

    /// Routes to try: `last_good` first, then the stored order (or `host`
    /// for a file from before routes), without duplicates. Never empty.
    pub(crate) fn route_order(&self, last_good: Option<&str>) -> Vec<String> {
        route_order(&self.host, &self.routes, last_good)
    }
}

/// Record `route` as `target`'s last good route, re-reading the file under
/// the lock: only a file that still holds the same pairing is written, so a
/// forgotten or replaced pairing is never brought back.
pub(super) fn remember_route(dir: &Path, target: &RemoteTarget, route: &str) {
    let _io = pairing_io();
    let Some(mut stored) = RemoteTarget::load_in(dir) else {
        return;
    };
    if !stored.same_pairing(target) || stored.last_good.as_deref() == Some(route) {
        return;
    }
    stored.last_good = Some(route.to_string());
    // Only a hint for the next socket; a failed write costs one timeout.
    let _ = stored.write_in(dir);
}

pub(super) fn route_order(host: &str, routes: &[String], last_good: Option<&str>) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    let stored = if routes.is_empty() {
        vec![host.to_string()]
    } else {
        routes.to_vec()
    };
    for route in last_good.map(str::to_string).into_iter().chain(stored) {
        if !route.is_empty() && !order.contains(&route) {
            order.push(route);
        }
    }
    order
}
