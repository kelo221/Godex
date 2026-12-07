//! Desktop TCP+TLS listener for phone sockets. Threads here only accept,
//! authenticate and move lines; every routing decision is made by the
//! gateway in `AppState`, which receives `GatewayEvent`s.
//!
//! The socket is bound to `0.0.0.0`; each accepted socket's local and peer
//! addresses decide before TLS whether it came in on an allowed route (the
//! current LAN address, loopback, the tailnet address when allowed), and
//! again under the pairing store's lock before `pair`/`auth` is accepted.
//! REMOTE_CONTROL.md, Transport and pairing.

use crate::backend::backlog::MAX_RAW_LINE_BYTES;
use crate::remote::handshake::{DesktopReply, HANDSHAKE_TIMEOUT, PhoneHello};
use crate::remote::line_socket::{LineSocket, POLL_INTERVAL};
use crate::remote::pairing::{Attempt, PairingStore};
use futures::channel::mpsc::UnboundedSender;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Bytes queued for one phone before the desktop gives up on it.
pub(crate) const MAX_QUEUED_BYTES: usize = 32 * 1024 * 1024;
/// Open sockets (including ones still authenticating).
const MAX_SOCKETS: usize = 16;
/// How long the accept thread reuses its LAN / tailnet address lookup.
const ROUTES_TTL: Duration = Duration::from_secs(2);

static NEXT_CONN: AtomicU64 = AtomicU64::new(1);

pub(crate) enum GatewayEvent {
    /// `generation` is the pairing store's `device_generation` the socket
    /// was admitted under; `via_tailnet` says it arrived on the tailnet
    /// address. The gateway drops sockets whose admission went stale.
    Authed {
        conn: u64,
        outbound: PhoneOutbound,
        device: String,
        generation: u64,
        via_tailnet: bool,
    },
    Line {
        conn: u64,
        line: String,
    },
    Closed {
        conn: u64,
    },
}

/// Desktop → phone line queue with a byte bound. Dropping every clone closes
/// the socket.
#[derive(Clone)]
pub(crate) struct PhoneOutbound {
    tx: Sender<String>,
    queued: Arc<AtomicUsize>,
}

impl PhoneOutbound {
    pub(crate) fn new() -> (Self, Receiver<String>, Arc<AtomicUsize>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let queued = Arc::new(AtomicUsize::new(0));
        (
            Self {
                tx,
                queued: queued.clone(),
            },
            rx,
            queued,
        )
    }

    /// False when the socket is gone or too far behind; the caller closes it.
    pub(crate) fn send(&self, line: String) -> bool {
        let len = line.len();
        if self.queued.load(Ordering::Relaxed) + len > MAX_QUEUED_BYTES {
            return false;
        }
        self.queued.fetch_add(len, Ordering::Relaxed);
        self.tx.send(line).is_ok()
    }
}

/// Stops the accept loop and every socket thread when dropped.
pub(crate) struct ListenerHandle {
    stop: Arc<AtomicBool>,
    pub(crate) addr: SocketAddr,
}

#[cfg(test)]
impl ListenerHandle {
    /// A handle with no socket behind it, for gateway tests.
    pub(crate) fn detached() -> Self {
        Self {
            stop: Arc::new(AtomicBool::new(false)),
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        }
    }
}

impl Drop for ListenerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub(crate) fn start(
    bind: SocketAddr,
    tls: Arc<rustls::ServerConfig>,
    store: Arc<Mutex<PairingStore>>,
    events: UnboundedSender<GatewayEvent>,
) -> std::io::Result<ListenerHandle> {
    let listener = TcpListener::bind(bind)?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let accept_stop = stop.clone();
    let open = Arc::new(AtomicUsize::new(0));
    // The accept loop never takes the store's lock: it reads this mirror.
    let allow_tailscale = store
        .lock()
        .map(|s| s.tailscale_flag())
        .map_err(|_| std::io::Error::other("pairing store unavailable"))?;
    std::thread::spawn(move || {
        let mut routes = NetRoutes::detect();
        let mut detected_at = Instant::now();
        while !accept_stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((tcp, peer)) => {
                    if open.load(Ordering::Relaxed) >= MAX_SOCKETS {
                        continue;
                    }
                    if detected_at.elapsed() >= ROUTES_TTL {
                        routes = NetRoutes::detect();
                        detected_at = Instant::now();
                    }
                    let Ok(local) = tcp.local_addr() else {
                        continue;
                    };
                    let arrival = Arrival::new(local.ip(), peer.ip());
                    if !arrival.allowed(allow_tailscale.load(Ordering::Relaxed), routes) {
                        continue;
                    }
                    open.fetch_add(1, Ordering::Relaxed);
                    let (tls, store, events, stop, open) = (
                        tls.clone(),
                        store.clone(),
                        events.clone(),
                        accept_stop.clone(),
                        open.clone(),
                    );
                    std::thread::spawn(move || {
                        serve(tcp, arrival, routes, tls, store, events, stop);
                        open.fetch_sub(1, Ordering::Relaxed);
                    });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    });
    Ok(ListenerHandle { stop, addr })
}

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

/// An accepted `pair`/`auth`.
struct Admitted {
    /// The device token on pairing.
    reply: Option<String>,
    device: String,
    generation: u64,
}

fn device_name(store: &PairingStore) -> String {
    store
        .file
        .device
        .as_ref()
        .map(|d| d.name.clone())
        .unwrap_or_default()
}

/// Check the first line under the store's lock. Err carries the error code
/// for the phone. `client_cert` is the SHA-256 of the TLS session's peer
/// certificate.
fn authenticate(
    line: &str,
    arrival: Arrival,
    routes: NetRoutes,
    client_cert: Option<&str>,
    store: &Mutex<PairingStore>,
) -> Result<Admitted, &'static str> {
    let mut store = store.lock().map_err(|_| "internal")?;
    // "Allow over Tailscale" may have changed since the accept.
    if !arrival.allowed(store.file.allow_tailscale, routes) {
        return Err("not_allowed");
    }
    let now = Instant::now();
    let peer = arrival.peer;
    let parsed = serde_json::from_str::<PhoneHello>(line);
    let kind = match parsed {
        Ok(PhoneHello::Pair { .. }) => Attempt::Pair,
        _ => Attempt::Auth,
    };
    if !store.allow_attempt(peer, kind, now) {
        return Err("rate_limited");
    }
    let hello = match (parsed, client_cert) {
        (Ok(hello), Some(cert)) => Ok((hello, cert)),
        _ => Err("bad_handshake"),
    };
    let outcome = match hello {
        Ok((
            PhoneHello::Pair {
                pairing_token,
                device_name,
            },
            cert,
        )) => store
            .pair(&pairing_token, &device_name, cert, now)
            .map(|device_token| Admitted {
                reply: Some(DesktopReply::Paired { device_token }.line()),
                device: self::device_name(&store),
                generation: store.device_generation,
            })
            .ok_or("invalid_pairing_token"),
        Ok((PhoneHello::Auth { device_token }, cert)) => store
            .verify(&device_token, cert)
            .map(|()| Admitted {
                reply: None,
                device: self::device_name(&store),
                generation: store.device_generation,
            })
            .map_err(|refusal| refusal.code()),
        Ok(_) => Err("bad_handshake"),
        Err(code) => Err(code),
    };
    match (&outcome, kind) {
        (Err(_), _) => store.record_failure(peer, kind, now),
        (Ok(_), Attempt::Pair) => store.clear_failures(peer),
        (Ok(_), Attempt::Auth) => {}
    }
    outcome
}

fn serve(
    tcp: TcpStream,
    arrival: Arrival,
    routes: NetRoutes,
    tls: Arc<rustls::ServerConfig>,
    store: Arc<Mutex<PairingStore>>,
    events: UnboundedSender<GatewayEvent>,
    stop: Arc<AtomicBool>,
) {
    let _ = tcp.set_nonblocking(false);
    let _ = tcp.set_nodelay(true);
    if tcp.set_read_timeout(Some(POLL_INTERVAL)).is_err() {
        return;
    }
    let Ok(server) = rustls::ServerConnection::new(tls) else {
        return;
    };
    let mut sock = LineSocket::new(rustls::StreamOwned::new(server, tcp), MAX_RAW_LINE_BYTES);
    let Ok(first) = sock.read_line_within(HANDSHAKE_TIMEOUT) else {
        return;
    };
    // The handshake is complete once a line has arrived. The pin is checked
    // against the session's certificate, never against anything the phone
    // writes in JSON.
    let client_cert = sock
        .get_mut()
        .conn
        .peer_certificates()
        .and_then(|certs| certs.first())
        .map(|cert| crate::remote::tls::fingerprint(cert));
    let admitted = match authenticate(&first, arrival, routes, client_cert.as_deref(), &store) {
        Ok(admitted) => {
            if let Some(reply) = &admitted.reply
                && sock.write_line(reply).is_err()
            {
                return;
            }
            admitted
        }
        Err(code) => {
            let _ = sock.write_line(&DesktopReply::error(code));
            return;
        }
    };
    let conn = NEXT_CONN.fetch_add(1, Ordering::Relaxed);
    let (outbound, out_rx, queued) = PhoneOutbound::new();
    if events
        .unbounded_send(GatewayEvent::Authed {
            conn,
            outbound,
            device: admitted.device,
            generation: admitted.generation,
            via_tailnet: arrival.via_tailnet(),
        })
        .is_err()
    {
        return;
    }
    pump(&mut sock, conn, &out_rx, &queued, &events, &stop);
    let _ = events.unbounded_send(GatewayEvent::Closed { conn });
    let stream = sock.get_mut();
    stream.conn.send_close_notify();
    let _ = stream.flush();
}

fn pump<S: std::io::Read + Write>(
    sock: &mut LineSocket<S>,
    conn: u64,
    out_rx: &Receiver<String>,
    queued: &AtomicUsize,
    events: &UnboundedSender<GatewayEvent>,
    stop: &AtomicBool,
) {
    while !stop.load(Ordering::Relaxed) {
        loop {
            match out_rx.try_recv() {
                Ok(line) => {
                    let written = sock.write_line(&line);
                    queued.fetch_sub(line.len(), Ordering::Relaxed);
                    if written.is_err() {
                        return;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        match sock.read_lines() {
            Ok(lines) => {
                for line in lines {
                    if events
                        .unbounded_send(GatewayEvent::Line { conn, line })
                        .is_err()
                    {
                        return;
                    }
                }
            }
            Err(_) => return,
        }
    }
}

/// The address of the interface that carries the default route. Connecting
/// a UDP socket sends nothing; it only selects the route.
pub(crate) fn lan_ip() -> Option<IpAddr> {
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
pub(crate) fn tailscale_ip() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect(TAILSCALE_SERVICE).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if is_tailnet(ip) => Some(ip),
        _ => None,
    }
}

/// 100.64.0.0/10, the CGNAT range Tailscale assigns tailnet addresses from.
pub(crate) fn is_tailnet(ip: Ipv4Addr) -> bool {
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
#[path = "listener_tests.rs"]
mod tests;
