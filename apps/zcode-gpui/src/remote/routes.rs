//! The desktop's phone-reachable routes: the current LAN and tailnet
//! addresses, the rule that decides whether an accepted socket arrived on
//! an allowed route, and the address list a pairing link carries.
//! REMOTE_CONTROL.md, Transport and pairing.

use std::net::{IpAddr, Ipv4Addr};

/// This machine's phone-reachable addresses at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct NetRoutes {
    pub lan: Option<IpAddr>,
    pub tailnet: Option<Ipv4Addr>,
}

impl NetRoutes {
    pub(crate) fn detect() -> Self {
        Self {
            lan: lan_ip(),
            tailnet: tailscale_ip(),
        }
    }
}

/// Where a socket arrived: its local and peer addresses, canonical (an
/// IPv4-mapped IPv6 address compares as IPv4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Arrival {
    pub local: IpAddr,
    pub peer: IpAddr,
}

impl Arrival {
    pub(crate) fn new(local: IpAddr, peer: IpAddr) -> Self {
        Self {
            local: local.to_canonical(),
            peer: peer.to_canonical(),
        }
    }

    /// Arrived on the tailnet address.
    pub(crate) fn via_tailnet(&self) -> bool {
        matches!(self.local, IpAddr::V4(v4) if is_tailnet(v4))
    }

    /// The route rule. Without Tailscale allowed, any peer in 100.64.0.0/10
    /// is refused. Otherwise accept the current LAN address or loopback, and
    /// a tailnet local address only when it is the detected tailnet address
    /// and Tailscale is allowed. Unknown addresses never pass, including a
    /// tailnet address while Tailscale is not detected.
    pub(crate) fn allowed(&self, allow_tailscale: bool, routes: NetRoutes) -> bool {
        let peer_on_tailnet = matches!(self.peer, IpAddr::V4(v4) if is_tailnet(v4));
        if peer_on_tailnet && !allow_tailscale {
            return false;
        }
        if self.via_tailnet() {
            return allow_tailscale
                && matches!(self.local, IpAddr::V4(v4) if routes.tailnet == Some(v4));
        }
        self.local.is_loopback() || routes.lan == Some(self.local)
    }
}

/// The address of the interface that carries the default route. Connecting
/// a UDP socket sends nothing; it only selects the route.
fn lan_ip() -> Option<IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// Tailscale's service address; routed into the tailnet when Tailscale is up.
const TAILSCALE_SERVICE: &str = "100.100.100.100:53";

/// This machine's tailnet IPv4, if Tailscale is up. Same trick as `lan_ip`:
/// the local address chosen for Tailscale's service address, accepted only
/// inside 100.64.0.0/10 (without Tailscale it is the default-route address).
fn tailscale_ip() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect(TAILSCALE_SERVICE).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if is_tailnet(ip) => Some(ip),
        _ => None,
    }
}

/// 100.64.0.0/10, the CGNAT range Tailscale assigns tailnet addresses from.
fn is_tailnet(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (b & 0b1100_0000) == 0b0100_0000
}

/// Addresses for the pairing link, LAN first, then the tailnet address when
/// Tailscale is allowed. An address in 100.64.0.0/10 is never listed as the
/// LAN (a default route through a Tailscale exit node is not a LAN).
pub(crate) fn pair_routes(routes: NetRoutes, allow_tailscale: bool) -> Vec<String> {
    let mut list = Vec::new();
    if let Some(lan) = routes.lan.map(|ip| ip.to_canonical())
        && !matches!(lan, IpAddr::V4(v4) if is_tailnet(v4))
    {
        list.push(lan.to_string());
    }
    if allow_tailscale && let Some(tailnet) = routes.tailnet {
        list.push(tailnet.to_string());
    }
    list
}

#[cfg(test)]
#[path = "routes_tests.rs"]
mod tests;
