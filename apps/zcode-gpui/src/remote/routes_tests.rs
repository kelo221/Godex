//! Route rules without sockets: the phone's route order, the tailnet range,
//! the arrival rule for accepted sockets and the pairing link's addresses.

use super::*;
use crate::remote::client::RemoteTarget;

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
