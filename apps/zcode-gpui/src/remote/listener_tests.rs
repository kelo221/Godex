//! Real TLS sockets on loopback: the listener and the phone client against
//! each other, with a stand-in gateway answering the handshake.

use super::*;
use crate::remote::client::{LinkError, PhoneHome, RemoteTarget, list_workspaces_in, pair_in};
use crate::remote::handshake::RemoteWorkspace;
use crate::remote::link::PairLink;
use crate::remote::tls::TlsIdentity;
use futures::StreamExt;
use std::path::PathBuf;

struct Desktop {
    _handle: ListenerHandle,
    port: u16,
    fingerprint: String,
    store: Arc<Mutex<PairingStore>>,
}

fn workspaces() -> Vec<RemoteWorkspace> {
    vec![RemoteWorkspace {
        key: "C:\\w".into(),
        display: "w".into(),
        purpose: "project".into(),
    }]
}

fn temp_dir(prefix: &str) -> PathBuf {
    std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::now_v7()))
}

/// A phone with its own client certificate in a fresh data dir.
fn phone() -> PhoneHome {
    let dir = temp_dir("zcode-phone");
    let home = PhoneHome::open(dir.clone()).unwrap();
    assert_eq!(
        home_fingerprint(&dir),
        home_fingerprint(&dir),
        "identity persists"
    );
    home
}

fn home_fingerprint(dir: &std::path::Path) -> String {
    TlsIdentity::phone(dir).unwrap().fingerprint
}

/// Start a listener plus a gateway thread that answers `Authed` with the
/// workspace list, like `AppState` does.
fn desktop() -> Desktop {
    let dir = temp_dir("zcode-listener");
    let identity = TlsIdentity::desktop(&dir).unwrap();
    let again = TlsIdentity::desktop(&dir).unwrap();
    assert_eq!(identity.fingerprint, again.fingerprint, "identity persists");
    let store = Arc::new(Mutex::new(PairingStore::load(None)));
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    let handle = start(
        "127.0.0.1:0".parse().unwrap(),
        identity.server_config().unwrap(),
        store.clone(),
        tx,
    )
    .unwrap();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        while let Some(event) = futures::executor::block_on(rx.next()) {
            if let GatewayEvent::Authed { outbound, .. } = event {
                let line = DesktopReply::Workspaces {
                    workspaces: workspaces(),
                }
                .line();
                assert!(outbound.send(line));
                held.push(outbound);
            }
        }
    });
    let _ = std::fs::remove_dir_all(dir);
    Desktop {
        port: handle.addr.port(),
        _handle: handle,
        fingerprint: identity.fingerprint,
        store,
    }
}

fn link(desktop: &Desktop, token: String) -> PairLink {
    PairLink {
        host: "127.0.0.1".into(),
        port: desktop.port,
        fingerprint: desktop.fingerprint.clone(),
        token,
        routes: vec!["127.0.0.1".into()],
    }
}

fn pair_phone(desktop: &Desktop, home: &PhoneHome) -> RemoteTarget {
    let token = desktop
        .store
        .lock()
        .unwrap()
        .issue_pairing_token(Instant::now());
    pair_in(home, &link(desktop, token), "Pixel").unwrap().0
}

fn stored_pin(desktop: &Desktop) -> Option<String> {
    desktop
        .store
        .lock()
        .unwrap()
        .file
        .device
        .as_ref()
        .and_then(|d| d.client_cert_sha256.clone())
}

#[test]
fn pair_then_auth_lists_workspaces_and_pins_the_phone() {
    let desktop = desktop();
    let dir = temp_dir("zcode-phone");
    let home = PhoneHome::open(dir.clone()).unwrap();
    let token = desktop
        .store
        .lock()
        .unwrap()
        .issue_pairing_token(Instant::now());
    let (target, listed) = pair_in(&home, &link(&desktop, token.clone()), "Pixel").unwrap();
    assert_eq!(listed, workspaces());
    assert_eq!(
        desktop
            .store
            .lock()
            .unwrap()
            .file
            .device
            .as_ref()
            .unwrap()
            .name,
        "Pixel"
    );
    assert_eq!(
        stored_pin(&desktop),
        Some(home_fingerprint(&dir)),
        "the pin is the TLS peer certificate's fingerprint"
    );
    assert_eq!(target.last_good.as_deref(), Some("127.0.0.1"));
    assert_eq!(list_workspaces_in(&home, &target).unwrap(), workspaces());
    // The pairing token was single use.
    assert!(pair_in(&home, &link(&desktop, token), "Pixel").is_err());
}

#[test]
fn wrong_fingerprint_is_refused_by_the_phone() {
    let desktop = desktop();
    let target = RemoteTarget {
        host: "127.0.0.1".into(),
        port: desktop.port,
        fingerprint: "00".repeat(32),
        device_token: "x".into(),
        routes: Vec::new(),
        last_good: None,
    };
    let error = list_workspaces_in(&phone(), &target)
        .unwrap_err()
        .to_string();
    assert!(error.contains("desktop link failed"), "{error}");
}

#[test]
fn a_copied_token_from_another_certificate_is_refused() {
    let desktop = desktop();
    let target = pair_phone(&desktop, &phone());
    let error = list_workspaces_in(&phone(), &target)
        .unwrap_err()
        .to_string();
    assert!(error.contains("unauthorized"), "{error}");
}

#[test]
fn a_phone_without_a_client_certificate_fails_the_handshake() {
    let desktop = desktop();
    let target = pair_phone(&desktop, &phone());
    let tcp = TcpStream::connect(("127.0.0.1", desktop.port)).unwrap();
    tcp.set_read_timeout(Some(POLL_INTERVAL)).unwrap();
    let config = crate::remote::tls::client_config(&desktop.fingerprint, None).unwrap();
    let conn = rustls::ClientConnection::new(config, crate::remote::tls::server_name()).unwrap();
    let mut sock = LineSocket::new(rustls::StreamOwned::new(conn, tcp), MAX_RAW_LINE_BYTES);
    let hello = serde_json::to_string(&PhoneHello::Auth {
        device_token: target.device_token,
    })
    .unwrap();
    // TLS 1.3 lets the client finish first; the desktop's alert arrives on
    // the next read, and no reply line ever does.
    let _ = sock.write_line(&hello);
    assert!(sock.read_line_within(HANDSHAKE_TIMEOUT).is_err());
}

#[test]
fn re_pairing_replaces_the_pin() {
    let desktop = desktop();
    let (first_home, second_home) = (phone(), phone());
    let first = pair_phone(&desktop, &first_home);
    let first_pin = stored_pin(&desktop);
    let second = pair_phone(&desktop, &second_home);
    assert_ne!(stored_pin(&desktop), first_pin);
    assert_eq!(
        list_workspaces_in(&second_home, &second).unwrap(),
        workspaces()
    );
    // The old phone's certificate no longer matches, even with the new token.
    let error = list_workspaces_in(&first_home, &second)
        .unwrap_err()
        .to_string();
    assert!(error.contains("unauthorized"), "{error}");
    assert!(list_workspaces_in(&first_home, &first).is_err());
}

#[test]
fn revoked_or_unknown_devices_are_refused_and_rate_limited() {
    let desktop = desktop();
    let home = phone();
    let target = pair_phone(&desktop, &home);
    desktop.store.lock().unwrap().revoke().unwrap();
    assert_eq!(stored_pin(&desktop), None, "revoke clears the pin");
    let error = list_workspaces_in(&home, &target).unwrap_err().to_string();
    assert!(error.contains("unauthorized"), "{error}");
    for _ in 0..4 {
        let _ = list_workspaces_in(&home, &target);
    }
    let error = list_workspaces_in(&home, &target).unwrap_err().to_string();
    assert!(error.contains("rate_limited"), "{error}");
}

#[test]
fn a_device_paired_before_pinning_must_pair_again() {
    let desktop = desktop();
    let home = phone();
    let target = pair_phone(&desktop, &home);
    if let Some(device) = desktop.store.lock().unwrap().file.device.as_mut() {
        device.client_cert_sha256 = None;
    }
    assert_eq!(
        list_workspaces_in(&home, &target).unwrap_err(),
        LinkError::RepairRequired
    );
    for _ in 0..4 {
        let _ = list_workspaces_in(&home, &target);
    }
    let error = list_workspaces_in(&home, &target).unwrap_err();
    assert_eq!(
        error,
        LinkError::Failed("desktop refused: rate_limited".into()),
        "counted as auth failures"
    );
    // The pair counter is separate: re-pairing from the same IP still works.
    let repaired = pair_phone(&desktop, &home);
    assert_eq!(list_workspaces_in(&home, &repaired).unwrap(), workspaces());
}

#[test]
fn a_newer_link_invalidates_the_older_one() {
    let desktop = desktop();
    let older = desktop
        .store
        .lock()
        .unwrap()
        .issue_pairing_token(Instant::now());
    let _newer = desktop
        .store
        .lock()
        .unwrap()
        .issue_pairing_token(Instant::now());
    let error = pair_in(&phone(), &link(&desktop, older), "Pixel")
        .unwrap_err()
        .to_string();
    assert!(error.contains("invalid_pairing_token"), "{error}");
}

#[test]
fn last_good_never_resurrects_a_forgotten_or_replaced_pairing() {
    let desktop = desktop();
    let dir = temp_dir("zcode-phone");
    let home = PhoneHome::open(dir.clone()).unwrap();
    let mut target = pair_phone(&desktop, &home);
    target.last_good = None;
    let file = dir.join("remote-pairing.json");

    // Forgotten: the file stays gone after a successful auth.
    target.save_in(&dir).unwrap();
    RemoteTarget::forget_in(&dir);
    list_workspaces_in(&home, &target).unwrap();
    assert!(!file.exists(), "forgotten pairing written back");

    // Replaced by another pairing: that one is left untouched.
    let other = RemoteTarget {
        device_token: "another-pairing".into(),
        ..target.clone()
    };
    other.save_in(&dir).unwrap();
    list_workspaces_in(&home, &target).unwrap();
    let stored: RemoteTarget = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(stored, other);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_dead_route_falls_through_and_the_good_one_is_remembered() {
    let desktop = desktop();
    let dir = temp_dir("zcode-phone");
    let home = PhoneHome::open(dir.clone()).unwrap();
    let token = desktop
        .store
        .lock()
        .unwrap()
        .issue_pairing_token(Instant::now());
    let mut link = link(&desktop, token);
    // The listener is bound to 127.0.0.1 only, so 127.0.0.2 is refused.
    link.routes = vec!["127.0.0.2".into(), "127.0.0.1".into()];
    let (mut target, _) = pair_in(&home, &link, "Pixel").unwrap();
    assert_eq!(target.last_good.as_deref(), Some("127.0.0.1"));
    // Persisted pairing whose lastGood was lost: the next socket restores it.
    target.last_good = None;
    let save = serde_json::to_vec(&target).unwrap();
    std::fs::write(dir.join("remote-pairing.json"), save).unwrap();
    list_workspaces_in(&home, &target).unwrap();
    let stored: RemoteTarget =
        serde_json::from_slice(&std::fs::read(dir.join("remote-pairing.json")).unwrap()).unwrap();
    assert_eq!(stored.last_good.as_deref(), Some("127.0.0.1"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn routes_are_tried_last_good_first() {
    let target = RemoteTarget {
        host: "10.0.0.2".into(),
        port: 1,
        fingerprint: String::new(),
        device_token: String::new(),
        routes: vec!["10.0.0.2".into(), "100.64.1.2".into()],
        last_good: None,
    };
    assert_eq!(target.route_order(None), vec!["10.0.0.2", "100.64.1.2"]);
    assert_eq!(
        target.route_order(Some("100.64.1.2")),
        vec!["100.64.1.2", "10.0.0.2"]
    );
    let legacy: RemoteTarget =
        serde_json::from_str(r#"{"host":"10.0.0.2","port":1,"fingerprint":"f","deviceToken":"d"}"#)
            .unwrap();
    assert!(legacy.routes.is_empty() && legacy.last_good.is_none());
    assert_eq!(legacy.route_order(None), vec!["10.0.0.2"]);
}

#[test]
fn tailnet_range_is_100_64_slash_10() {
    let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
    assert!(is_tailnet(ip("100.64.0.1")));
    assert!(is_tailnet(ip("100.127.255.254")));
    assert!(!is_tailnet(ip("100.63.255.255")));
    assert!(!is_tailnet(ip("100.128.0.1")));
    assert!(!is_tailnet(ip("192.168.1.2")));
}

#[test]
fn accepted_sockets_must_arrive_on_an_allowed_route() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let at = |local: &str, peer: &str| Arrival::new(ip(local), ip(peer));
    let routes = NetRoutes {
        lan: Some(ip("192.168.1.20")),
        tailnet: Some("100.101.1.2".parse().unwrap()),
    };
    let lan_peer = "192.168.1.30";
    let tail_peer = "100.70.0.9";
    assert!(at("192.168.1.20", lan_peer).allowed(false, routes));
    assert!(at("127.0.0.1", "127.0.0.1").allowed(false, routes));
    assert!(
        at("::ffff:192.168.1.20", "::ffff:192.168.1.30").allowed(false, routes),
        "IPv4-mapped addresses are canonicalised"
    );
    // Another private interface (Docker, a VPN) is not the LAN.
    assert!(!at("10.1.2.3", lan_peer).allowed(true, routes));
    assert!(!at("203.0.113.9", lan_peer).allowed(true, routes));
    // Tailscale only when allowed, and only on the detected tailnet address.
    assert!(!at("100.101.1.2", tail_peer).allowed(false, routes));
    assert!(at("100.101.1.2", tail_peer).allowed(true, routes));
    assert!(!at("100.101.1.3", tail_peer).allowed(true, routes));
    // A tailnet peer is refused on any local address while not allowed.
    assert!(!at("192.168.1.20", tail_peer).allowed(false, routes));
    // Never fail open: Tailscale allowed but not detected.
    let undetected = NetRoutes {
        tailnet: None,
        ..routes
    };
    assert!(!at("100.101.1.2", tail_peer).allowed(true, undetected));
    // A default route through a Tailscale exit node is still Tailscale.
    let exit_node = NetRoutes {
        lan: Some(ip("100.101.1.2")),
        ..routes
    };
    assert!(!at("100.101.1.2", "100.64.0.5").allowed(false, exit_node));
    assert!(Arrival::new(ip("100.101.1.2"), ip(lan_peer)).via_tailnet());
}

#[test]
fn pair_routes_list_the_lan_then_tailscale_when_allowed() {
    let routes = NetRoutes {
        lan: Some("192.168.1.20".parse().unwrap()),
        tailnet: Some("100.101.1.2".parse().unwrap()),
    };
    assert_eq!(pair_routes(routes, false), vec!["192.168.1.20"]);
    assert_eq!(
        pair_routes(routes, true),
        vec!["192.168.1.20", "100.101.1.2"]
    );
    // A tailnet address is never the LAN route, detected or not.
    let exit_node = NetRoutes {
        lan: Some("100.101.1.2".parse().unwrap()),
        ..routes
    };
    assert_eq!(pair_routes(exit_node, true), vec!["100.101.1.2"]);
    let cgnat_lan = NetRoutes {
        lan: Some("100.80.0.4".parse().unwrap()),
        tailnet: None,
    };
    assert!(pair_routes(cgnat_lan, true).is_empty());
}

#[test]
fn outbound_queue_is_bounded() {
    let (outbound, _rx, _queued) = PhoneOutbound::new();
    assert!(outbound.send("x".repeat(MAX_QUEUED_BYTES - 1)));
    assert!(!outbound.send("yy".into()));
}
