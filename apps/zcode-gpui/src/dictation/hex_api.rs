//! Hex's loopback API (DICTATION.md): the discovery file, a minimal HTTP/1.1
//! client for 127.0.0.1 (one connection per request), and the error codes the
//! UI turns into messages.

use crate::shared::i18n::label;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// `/finish` may take up to 120 s on Hex's side before it answers 504.
const READ_TIMEOUT: Duration = Duration::from_secs(130);
/// JSON replies are small; this only guards against a runaway body.
const MAX_BODY: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum HexError {
    /// No discovery file, or nothing listens on its port.
    NotRunning,
    Unauthorized,
    Api {
        status: u16,
        code: String,
    },
    Transport(String),
}

impl HexError {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::NotRunning => label(
                "Hex isn't running. Start Hex and try again.",
                "Hex 未运行。请启动 Hex 后重试。",
            )
            .into(),
            Self::Unauthorized => label(
                "Hex rejected GCode's token. Restart Hex and try again.",
                "Hex 拒绝了 GCode 的令牌。请重启 Hex 后重试。",
            )
            .into(),
            Self::Api { code, .. } if code == "model-not-loaded" => label(
                "Hex has no speech model loaded. Dictate once in Hex, then try again.",
                "Hex 未加载语音模型。请先在 Hex 中听写一次，然后重试。",
            )
            .into(),
            Self::Api { code, .. } if code == "stream-busy" => label(
                "Hex is busy with another dictation.",
                "Hex 正在处理另一段听写。",
            )
            .into(),
            Self::Api { status, code } => {
                format!(
                    "{} {code} ({status})",
                    label("Hex dictation failed:", "Hex 听写失败：")
                )
            }
            Self::Transport(reason) => {
                format!(
                    "{} {reason}",
                    label("Hex dictation failed:", "Hex 听写失败：")
                )
            }
        }
    }
}

/// Hex's data folder, where `local-api.json` lives.
pub(crate) fn data_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("hex"));
    }
    let home = crate::shared::settings::resolve_user_home_dir();
    if cfg!(target_os = "macos") {
        return Some(
            std::env::var_os("HEX_APPLICATION_SUPPORT_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("Library/Application Support/hex")),
        );
    }
    Some(
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"))
            .join("hex"),
    )
}

pub(crate) fn discovery_file() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("local-api.json"))
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Endpoint {
    pub(crate) port: u16,
    pub(crate) token: String,
}

pub(crate) fn parse_endpoint(json: &str) -> Option<Endpoint> {
    let value: Value = serde_json::from_str(json).ok()?;
    let port = u16::try_from(value.get("port")?.as_u64()?).ok()?;
    let token = value.get("token")?.as_str()?.to_string();
    (port != 0 && !token.is_empty()).then_some(Endpoint { port, token })
}

pub(crate) fn read_endpoint() -> Result<Endpoint, HexError> {
    let path = discovery_file().ok_or(HexError::NotRunning)?;
    let json = std::fs::read_to_string(path).map_err(|_| HexError::NotRunning)?;
    parse_endpoint(&json).ok_or_else(|| HexError::Transport("bad local-api.json".into()))
}

/// Status line and the headers the client acts on.
#[derive(Debug, PartialEq)]
pub(crate) struct Head {
    pub(crate) status: u16,
    pub(crate) content_length: Option<usize>,
    pub(crate) chunked: bool,
}

pub(crate) fn read_head(reader: &mut impl BufRead) -> Result<Head, HexError> {
    let mut line = String::new();
    reader.read_line(&mut line).map_err(transport)?;
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| HexError::Transport(format!("bad status line {:?}", line.trim())))?;
    let mut head = Head {
        status,
        content_length: None,
        chunked: false,
    };
    loop {
        line.clear();
        if reader.read_line(&mut line).map_err(transport)? == 0 || line.trim().is_empty() {
            return Ok(head);
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            head.content_length = value.parse().ok();
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            head.chunked = value.eq_ignore_ascii_case("chunked");
        }
    }
}

pub(crate) fn read_body(reader: &mut impl BufRead, head: &Head) -> Result<Vec<u8>, HexError> {
    let mut body = Vec::new();
    if head.chunked {
        let mut line = String::new();
        loop {
            line.clear();
            reader.read_line(&mut line).map_err(transport)?;
            let size = usize::from_str_radix(line.trim().split(';').next().unwrap_or(""), 16)
                .map_err(|_| HexError::Transport("bad chunk size".into()))?;
            if size == 0 || body.len() + size > MAX_BODY {
                return Ok(body);
            }
            let start = body.len();
            body.resize(start + size, 0);
            reader.read_exact(&mut body[start..]).map_err(transport)?;
            line.clear();
            reader.read_line(&mut line).map_err(transport)?;
        }
    }
    match head.content_length {
        Some(len) if len <= MAX_BODY => {
            body.resize(len, 0);
            reader.read_exact(&mut body).map_err(transport)?;
        }
        _ => {
            reader
                .take(MAX_BODY as u64)
                .read_to_end(&mut body)
                .map_err(transport)?;
        }
    }
    Ok(body)
}

/// Maps a finished response to its JSON body (`Null` when empty) or an error.
pub(crate) fn to_result(status: u16, body: &[u8]) -> Result<Value, HexError> {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    match status {
        200..=299 => Ok(value),
        401 => Err(HexError::Unauthorized),
        _ => Err(HexError::Api {
            status,
            code: value
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
        }),
    }
}

fn transport(error: std::io::Error) -> HexError {
    HexError::Transport(error.to_string())
}

/// A stream's id and owner token, sent on every `/streams/{id}/…` call.
#[derive(Debug, Clone)]
pub(crate) struct StreamRef {
    pub(crate) id: u64,
    pub(crate) owner: String,
}

impl Endpoint {
    fn send(
        &self,
        method: &str,
        path: &str,
        stream: Option<&StreamRef>,
        content_type: &str,
        body: &[u8],
    ) -> Result<BufReader<TcpStream>, HexError> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        // Windows retries a refused loopback connect for about 2 s, so a
        // timeout here means the same thing as a refusal: nobody listens.
        let mut socket =
            TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).map_err(|e| match e.kind() {
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::TimedOut => {
                    HexError::NotRunning
                }
                _ => transport(e),
            })?;
        socket
            .set_read_timeout(Some(READ_TIMEOUT))
            .map_err(transport)?;
        socket.set_nodelay(true).map_err(transport)?;
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nConnection: close\r\nContent-Length: {}\r\n",
            self.port,
            self.token,
            body.len()
        );
        if let Some(stream) = stream {
            head.push_str(&format!("X-Hex-Stream-Token: {}\r\n", stream.owner));
        }
        if !body.is_empty() {
            head.push_str(&format!("Content-Type: {content_type}\r\n"));
        }
        head.push_str("\r\n");
        socket.write_all(head.as_bytes()).map_err(transport)?;
        socket.write_all(body).map_err(transport)?;
        Ok(BufReader::new(socket))
    }

    pub(crate) fn call(
        &self,
        method: &str,
        path: &str,
        stream: Option<&StreamRef>,
        content_type: &str,
        body: &[u8],
    ) -> Result<Value, HexError> {
        let mut reader = self.send(method, path, stream, content_type, body)?;
        let head = read_head(&mut reader)?;
        let body = read_body(&mut reader, &head)?;
        to_result(head.status, &body)
    }

    /// Opens the stream's SSE feed; the reader sits at the start of the body
    /// (Hex answers it with `Connection: close`, so the body ends with the stream).
    pub(crate) fn events(&self, stream: &StreamRef) -> Result<BufReader<TcpStream>, HexError> {
        let path = format!("/streams/{}/events", stream.id);
        let mut reader = self.send("GET", &path, Some(stream), "", &[])?;
        let head = read_head(&mut reader)?;
        if head.status != 200 {
            let body = read_body(&mut reader, &head)?;
            return Err(to_result(head.status, &body)
                .err()
                .unwrap_or(HexError::Api {
                    status: head.status,
                    code: "unexpected-status".into(),
                }));
        }
        if head.chunked {
            return Err(HexError::Transport("chunked event stream".into()));
        }
        // SSE is open-ended: no read timeout beyond Hex's 15 s keep-alives.
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(60)))
            .map_err(transport)?;
        Ok(reader)
    }
}
