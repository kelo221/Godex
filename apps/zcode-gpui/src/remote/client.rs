//! Phone side: the stored pairing, pairing and listing over a short socket,
//! and `connect`, which produces the same `Connection` a local CLI spawn
//! does, so everything above it is unchanged. Every socket presents the
//! phone's client certificate and tries the desktop's routes, last good first.

use crate::backend::backlog::{
    EventBacklog, MAX_LOG_BACKLOG_BYTES, MAX_PROTOCOL_BACKLOG_BYTES, MAX_RAW_LINE_BYTES, push_event,
};
use crate::backend::conn::{BackendExit, ConnEvent, Connection};
use crate::remote::handshake::{DesktopReply, HANDSHAKE_TIMEOUT, PhoneHello, RemoteWorkspace};
use crate::remote::line_socket::{LineSocket, POLL_INTERVAL};
use crate::remote::link::PairLink;
use crate::remote::tls::TlsIdentity;
use serde::{Deserialize, Serialize};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound for one route: every resolved address, connect and handshake.
const ROUTE_DEADLINE: Duration = Duration::from_secs(10);
const PAIRING_FILE: &str = "remote-pairing.json";

/// Shown when the desktop has this phone's token but no certificate pin (it
/// was paired before pinning).
pub(crate) const REPAIR_REQUIRED: &str = "The desktop needs this phone to pair again. On the desktop, open Settings › Phone, create a new pairing link and scan it.";

/// Why a desktop link failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkError {
    /// The desktop answered `repair_required`: retrying cannot help, only a
    /// new pairing link does.
    RepairRequired,
    Failed(String),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RepairRequired => f.write_str(REPAIR_REQUIRED),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

impl From<String> for LinkError {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

impl From<&str> for LinkError {
    fn from(reason: &str) -> Self {
        Self::Failed(reason.into())
    }
}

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

    fn app_dir() -> PathBuf {
        crate::shared::data_paths::paths().data_root()
    }

    pub(crate) fn load() -> Option<Self> {
        Self::load_in(&Self::app_dir())
    }

    fn load_in(dir: &Path) -> Option<Self> {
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

    fn same_pairing(&self, other: &Self) -> bool {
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
fn remember_route(dir: &Path, target: &RemoteTarget, route: &str) {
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

fn route_order(host: &str, routes: &[String], last_good: Option<&str>) -> Vec<String> {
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

/// The phone's data dir: its TLS client identity and `remote-pairing.json`.
#[derive(Clone)]
pub(crate) struct PhoneHome {
    dir: PathBuf,
    identity: Arc<TlsIdentity>,
}

impl PhoneHome {
    /// Load the client identity in `dir`, creating it on first use.
    pub(crate) fn open(dir: PathBuf) -> Result<Self, String> {
        let identity = Arc::new(TlsIdentity::phone(&dir)?);
        Ok(Self { dir, identity })
    }

    /// The app's data root, loaded once. The lock also keeps two sockets
    /// from creating the client key at the same time.
    pub(crate) fn app() -> Result<Self, String> {
        static APP: Mutex<Option<PhoneHome>> = Mutex::new(None);
        let mut slot = APP.lock().map_err(|_| "phone identity unavailable")?;
        if let Some(home) = slot.as_ref() {
            return Ok(home.clone());
        }
        let home = Self::open(RemoteTarget::app_dir())?;
        *slot = Some(home.clone());
        Ok(home)
    }
}

type ClientSocket = LineSocket<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>;

/// One route: every address it resolves to, in order, within
/// `ROUTE_DEADLINE`. A route counts only once the TLS handshake has verified
/// the pinned desktop certificate, so a wrong host there is just a failure.
fn open_route(
    identity: Option<&TlsIdentity>,
    host: &str,
    port: u16,
    fingerprint: &str,
) -> Result<ClientSocket, String> {
    let deadline = Instant::now() + ROUTE_DEADLINE;
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("bad desktop address: {e}"))?
        .collect();
    let mut last_error = String::from("bad desktop address");
    for addr in addrs {
        if Instant::now() >= deadline {
            break;
        }
        match handshake(identity, addr, fingerprint, deadline) {
            Ok(sock) => return Ok(sock),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

fn handshake(
    identity: Option<&TlsIdentity>,
    addr: SocketAddr,
    fingerprint: &str,
    deadline: Instant,
) -> Result<ClientSocket, String> {
    let left = || deadline.saturating_duration_since(Instant::now());
    let mut tcp = TcpStream::connect_timeout(&addr, left().min(CONNECT_TIMEOUT))
        .map_err(|e| format!("desktop unreachable: {e}"))?;
    let _ = tcp.set_nodelay(true);
    let config = crate::remote::tls::client_config(fingerprint, identity)?;
    let mut conn = rustls::ClientConnection::new(config, crate::remote::tls::server_name())
        .map_err(|e| e.to_string())?;
    while conn.is_handshaking() {
        let remaining = left();
        if remaining.is_zero() {
            return Err("desktop link failed: handshake timed out".into());
        }
        tcp.set_read_timeout(Some(remaining))
            .and_then(|()| tcp.set_write_timeout(Some(remaining)))
            .map_err(|e| e.to_string())?;
        conn.complete_io(&mut tcp)
            .map_err(|e| format!("desktop link failed: {e}"))?;
    }
    tcp.set_write_timeout(None)
        .and_then(|()| tcp.set_read_timeout(Some(POLL_INTERVAL)))
        .map_err(|e| e.to_string())?;
    Ok(LineSocket::new(
        rustls::StreamOwned::new(conn, tcp),
        MAX_RAW_LINE_BYTES,
    ))
}

/// The first route in `routes` that reaches the pinned desktop, with that
/// route. The error is the last route's.
fn open_socket(
    identity: Option<&TlsIdentity>,
    routes: &[String],
    port: u16,
    fingerprint: &str,
) -> Result<(ClientSocket, String), String> {
    let mut last_error = String::from("bad desktop address");
    for route in routes {
        match open_route(identity, route, port, fingerprint) {
            Ok(sock) => return Ok((sock, route.clone())),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

fn send(sock: &mut ClientSocket, hello: &PhoneHello) -> Result<(), LinkError> {
    let line = serde_json::to_string(hello).map_err(|e| e.to_string())?;
    sock.write_line(&line)
        .map_err(|e| format!("desktop link failed: {e}").into())
}

fn expect(sock: &mut ClientSocket) -> Result<DesktopReply, LinkError> {
    let line = sock
        .read_line_within(HANDSHAKE_TIMEOUT)
        .map_err(|e| format!("desktop link failed: {e}"))?;
    match serde_json::from_str(&line) {
        Ok(DesktopReply::Error { code }) if code == "repair_required" => {
            Err(LinkError::RepairRequired)
        }
        Ok(DesktopReply::Error { code }) => Err(format!("desktop refused: {code}").into()),
        Ok(reply) => Ok(reply),
        Err(_) => Err("unexpected reply from the desktop".into()),
    }
}

fn expect_workspaces(sock: &mut ClientSocket) -> Result<Vec<RemoteWorkspace>, LinkError> {
    match expect(sock)? {
        DesktopReply::Workspaces { workspaces } => Ok(workspaces),
        _ => Err("unexpected reply from the desktop".into()),
    }
}

fn auth(
    home: &PhoneHome,
    target: &RemoteTarget,
) -> Result<(ClientSocket, Vec<RemoteWorkspace>), LinkError> {
    // The file owns `lastGood`; the in-memory copies held by workspaces only
    // fall back to their own value.
    let last_good = RemoteTarget::load_in(&home.dir)
        .filter(|stored| stored.same_pairing(target))
        .and_then(|stored| stored.last_good)
        .or_else(|| target.last_good.clone());
    let (mut sock, route) = open_socket(
        Some(&home.identity),
        &target.route_order(last_good.as_deref()),
        target.port,
        &target.fingerprint,
    )?;
    send(
        &mut sock,
        &PhoneHello::Auth {
            device_token: target.device_token.clone(),
        },
    )?;
    let workspaces = expect_workspaces(&mut sock)?;
    remember_route(&home.dir, target, &route);
    Ok((sock, workspaces))
}

/// Pair with the desktop from a link. Blocking; run off the UI thread.
pub(crate) fn pair(
    link: &PairLink,
    device_name: &str,
) -> Result<(RemoteTarget, Vec<RemoteWorkspace>), LinkError> {
    pair_in(&PhoneHome::app()?, link, device_name)
}

pub(crate) fn pair_in(
    home: &PhoneHome,
    link: &PairLink,
    device_name: &str,
) -> Result<(RemoteTarget, Vec<RemoteWorkspace>), LinkError> {
    let routes = route_order(&link.host, &link.routes, None);
    let (mut sock, route) =
        open_socket(Some(&home.identity), &routes, link.port, &link.fingerprint)?;
    send(
        &mut sock,
        &PhoneHello::Pair {
            pairing_token: link.token.clone(),
            device_name: device_name.into(),
        },
    )?;
    let DesktopReply::Paired { device_token } = expect(&mut sock)? else {
        return Err("unexpected reply from the desktop".into());
    };
    let workspaces = expect_workspaces(&mut sock)?;
    Ok((
        RemoteTarget {
            host: link.host.clone(),
            port: link.port,
            fingerprint: link.fingerprint.clone(),
            device_token,
            routes,
            last_good: Some(route),
        },
        workspaces,
    ))
}

/// The desktop's workspace list. Blocking; run off the UI thread.
pub(crate) fn list_workspaces(target: &RemoteTarget) -> Result<Vec<RemoteWorkspace>, LinkError> {
    list_workspaces_in(&PhoneHome::app()?, target)
}

pub(crate) fn list_workspaces_in(
    home: &PhoneHome,
    target: &RemoteTarget,
) -> Result<Vec<RemoteWorkspace>, LinkError> {
    auth(home, target).map(|(_, workspaces)| workspaces)
}

/// Open `ws_key` on the desktop. Returns at once; the TLS handshake and
/// `auth`/`open` run on the IO thread, and failures arrive as a log line
/// followed by `Exited`, like a CLI that died during startup. A
/// `repair_required` refusal rides on that `Exited`, for this connection only.
pub(crate) fn connect(target: &RemoteTarget, ws_key: &str) -> Connection {
    let (in_tx, in_rx) = std::sync::mpsc::channel::<String>();
    let (ev_tx, ev_rx) = futures::channel::mpsc::unbounded::<ConnEvent>();
    let backlog = EventBacklog::new(MAX_PROTOCOL_BACKLOG_BYTES);
    let log_backlog = EventBacklog::new(MAX_LOG_BACKLOG_BYTES);
    let stop = Arc::new(AtomicBool::new(false));
    let (target, ws_key) = (target.clone(), ws_key.to_string());
    let (thread_backlog, thread_log_backlog, thread_stop) =
        (backlog.clone(), log_backlog.clone(), stop.clone());
    std::thread::spawn(move || {
        let reason = run(
            &target,
            &ws_key,
            &in_rx,
            &ev_tx,
            &thread_backlog,
            &thread_stop,
        );
        let line = format!("desktop link closed: {reason}");
        let len = line.len();
        push_event(&thread_log_backlog, &ev_tx, ConnEvent::Log(line), len);
        let exit = (reason == LinkError::RepairRequired).then_some(BackendExit {
            code: None,
            killed_by_gpui: false,
            repair_required: true,
        });
        let _ = ev_tx.unbounded_send(ConnEvent::Exited(exit));
    });
    Connection {
        pid: 0,
        events: ev_rx,
        inbound: in_tx,
        kill: Box::new(move || stop.store(true, Ordering::Relaxed)),
        backlog,
        log_backlog,
    }
}

fn run(
    target: &RemoteTarget,
    ws_key: &str,
    inbound: &std::sync::mpsc::Receiver<String>,
    events: &futures::channel::mpsc::UnboundedSender<ConnEvent>,
    backlog: &EventBacklog,
    stop: &AtomicBool,
) -> LinkError {
    let home = match PhoneHome::app() {
        Ok(home) => home,
        Err(error) => return error.into(),
    };
    let (mut sock, _) = match auth(&home, target) {
        Ok(ok) => ok,
        Err(error) => return error,
    };
    if let Err(error) = send(
        &mut sock,
        &PhoneHello::Open {
            workspace_key: ws_key.into(),
        },
    ) {
        return error;
    }
    match expect(&mut sock) {
        Ok(DesktopReply::Opened) => {}
        Ok(_) => return "unexpected reply from the desktop".into(),
        Err(error) => return error,
    }
    while !stop.load(Ordering::Relaxed) {
        loop {
            match inbound.try_recv() {
                Ok(line) => {
                    if let Err(error) = sock.write_line(&line) {
                        return error.to_string().into();
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return "closed".into(),
            }
        }
        match sock.read_lines() {
            Ok(lines) => {
                for line in lines {
                    let len = line.len();
                    if !push_event(backlog, events, ConnEvent::Line(line), len) {
                        return "event queue closed".into();
                    }
                }
            }
            Err(error) => return error.to_string().into(),
        }
    }
    "closed".into()
}
