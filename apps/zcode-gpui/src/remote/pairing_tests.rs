//! Pairing store without sockets: token lifetime, the device pin, revoke,
//! per-IP failure limits and the `phone-remote.json` round trip.

use super::*;

const PIN: &str = "aa";
const OTHER_PIN: &str = "bb";

fn store() -> PairingStore {
    PairingStore::load(None)
}

#[test]
fn pairing_token_is_single_use_and_replaces_the_device() {
    let mut s = store();
    let now = Instant::now();
    let token = s.issue_pairing_token(now);
    let first = s
        .pair(&token, "Pixel", PIN, now)
        .expect("valid token pairs");
    assert_eq!(s.verify(&first, PIN), Ok(()));
    assert_eq!(
        s.pair(&token, "Pixel", PIN, now),
        None,
        "token is single use"
    );

    let token = s.issue_pairing_token(now);
    let second = s.pair(&token, "Other", OTHER_PIN, now).unwrap();
    assert_eq!(
        s.verify(&first, PIN),
        Err(AuthRefusal::Unauthorized),
        "a new pairing replaces the old phone"
    );
    assert_eq!(s.verify(&second, OTHER_PIN), Ok(()));
    assert_eq!(
        s.verify(&second, PIN),
        Err(AuthRefusal::Unauthorized),
        "re-pairing replaces the pin"
    );
    assert_eq!(s.file.device.as_ref().unwrap().name, "Other");
    assert_ne!(s.file.device.as_ref().unwrap().token_sha256, second);
}

#[test]
fn auth_needs_both_the_token_and_the_pinned_certificate() {
    let mut s = store();
    let now = Instant::now();
    let token = s.issue_pairing_token(now);
    let device = s.pair(&token, "Pixel", "AA", now).unwrap();
    assert_eq!(s.verify(&device, PIN), Ok(()), "pins compare lowercase");
    assert_eq!(s.verify(&device, OTHER_PIN), Err(AuthRefusal::Unauthorized));
    assert_eq!(s.verify("wrong", PIN), Err(AuthRefusal::Unauthorized));
}

#[test]
fn a_newer_link_invalidates_the_older_one_and_pairing_clears_both() {
    let mut s = store();
    let now = Instant::now();
    let older = s.issue_pairing_token(now);
    let newer = s.issue_pairing_token(now);
    assert_eq!(s.pair(&older, "Pixel", PIN, now), None);
    assert!(s.pair(&newer, "Pixel", PIN, now).is_some());
    assert!(s.pending.is_none(), "a pairing clears the pending link");
    let token = s.issue_pairing_token(now);
    s.clear_pending();
    assert_eq!(s.pair(&token, "Pixel", PIN, now), None);
}

#[test]
fn pairing_tokens_expire() {
    let mut s = store();
    let issued = Instant::now();
    let token = s.issue_pairing_token(issued);
    let later = issued + PAIRING_TOKEN_TTL + Duration::from_secs(1);
    assert_eq!(s.pair(&token, "Pixel", PIN, later), None);
}

#[test]
fn revoke_forgets_the_device_and_its_pin() {
    let mut s = store();
    let now = Instant::now();
    let token = s.issue_pairing_token(now);
    let device = s.pair(&token, "Pixel", PIN, now).unwrap();
    let generation = s.device_generation;
    s.revoke().unwrap();
    assert_eq!(s.verify(&device, PIN), Err(AuthRefusal::Unauthorized));
    assert!(s.file.device.is_none());
    assert!(s.device_generation > generation);
}

#[test]
fn failed_attempts_are_rate_limited_per_ip() {
    let mut s = store();
    let ip: IpAddr = "192.168.1.9".parse().unwrap();
    let other: IpAddr = "192.168.1.10".parse().unwrap();
    let now = Instant::now();
    for _ in 0..MAX_FAILURES {
        assert!(s.allow_attempt(ip, Attempt::Auth, now));
        s.record_failure(ip, Attempt::Auth, now);
    }
    assert!(!s.allow_attempt(ip, Attempt::Auth, now));
    assert!(s.allow_attempt(other, Attempt::Auth, now));
    assert!(
        s.allow_attempt(ip, Attempt::Pair, now),
        "auth failures do not block pairing"
    );
    s.clear_failures(ip);
    assert!(
        s.allow_attempt(ip, Attempt::Auth, now),
        "a pairing forgives"
    );
    s.record_failure(other, Attempt::Auth, now);
    assert!(s.allow_attempt(ip, Attempt::Auth, now + FAILURE_WINDOW));
    assert!(s.failures.is_empty(), "expired entries are pruned");
}

#[test]
fn file_round_trips_and_defaults_to_off() {
    let dir = std::env::temp_dir().join(format!("zcode-pairing-{}", uuid::Uuid::now_v7()));
    let path = dir.join("phone-remote.json");
    let mut s = PairingStore::load(Some(path.clone()));
    assert_eq!(s.file, PairingFile::default());
    assert!(!s.file.allow_tailscale);
    s.set_enabled(true).unwrap();
    s.set_allow_tailscale(true).unwrap();
    assert!(s.tailscale_flag().load(Ordering::Relaxed));
    let token = s.issue_pairing_token(Instant::now());
    s.pair(&token, "Pixel", PIN, Instant::now()).unwrap();
    let loaded = PairingStore::load(Some(path));
    assert!(loaded.file.enabled);
    assert!(loaded.file.allow_tailscale);
    assert!(loaded.tailscale_flag().load(Ordering::Relaxed));
    assert_eq!(loaded.file.device, s.file.device);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_file_from_before_pinning_loads_and_asks_for_a_new_pairing() {
    let legacy = format!(
        r#"{{"enabled":true,"device":{{"name":"Pixel","tokenSha256":"{}","pairedAtMs":1}}}}"#,
        sha256_hex("device-token")
    );
    let file: PairingFile = serde_json::from_str(&legacy).unwrap();
    assert!(file.enabled && !file.allow_tailscale);
    assert_eq!(file.device.as_ref().unwrap().client_cert_sha256, None);
    let mut s = store();
    s.file = file;
    assert_eq!(
        s.verify("device-token", PIN),
        Err(AuthRefusal::RepairRequired)
    );
    assert_eq!(s.verify("other", PIN), Err(AuthRefusal::Unauthorized));
}
