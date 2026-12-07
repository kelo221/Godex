//! Phone remote control over the local network (spec: REMOTE_CONTROL.md,
//! "LAN slice"). The desktop build runs a TLS gateway that lets a paired
//! phone share its workspace CLIs; the Android build connects to it instead
//! of launching a CLI itself.
//!
//! - `scope`: per phone socket allowlist, id remap and subscription routing.
//! - `pairing`, `tls`, `listener`, `routes`, `gateway`: the desktop side
//!   (`routes`: LAN / tailnet detection and the accepted-route rule).
//! - `staging`: desktop end of phone attachment uploads.
//! - `file_read`: desktop end of phone image fetches.
//! - `client`, `target`, `phone_state`, `phone_sync`, `phone_files`,
//!   `desktop_images`: the phone side (`target`: the stored pairing and its
//!   route order).
//! - `line_socket`, `link`, `handshake`: shared by both.

pub(crate) mod client;
pub(crate) mod desktop_images;
pub(crate) mod file_read;
pub(crate) mod gateway;
mod gateway_controls;
pub(crate) mod handshake;
pub(crate) mod line_socket;
pub(crate) mod link;
pub(crate) mod listener;
pub(crate) mod pairing;
pub mod phone_files;
pub(crate) mod phone_state;
mod phone_sync;
mod routes;
pub(crate) mod scope;
pub(crate) mod staging;
mod target;
pub(crate) mod tls;

use std::sync::Mutex;

/// Pairing link delivered by the platform (Android intent) before or after
/// the window exists; `AppState` polls it on the phone build.
static PENDING_LINK: Mutex<Option<String>> = Mutex::new(None);

/// Hand a `zcode-gpui://pair?...` link to the app. Called by the Android
/// entry when the OS opens such a link.
pub fn submit_pair_link(link: String) {
    if let Ok(mut slot) = PENDING_LINK.lock() {
        *slot = Some(link);
    }
}

pub(crate) fn take_pending_link() -> Option<String> {
    PENDING_LINK.lock().ok().and_then(|mut slot| slot.take())
}

/// Write `bytes` to `path` through a `.part` file and a rename, so a reader
/// never sees half a file. `private` files (keys, tokens) are created with
/// mode 0o600 on unix; on Windows the per-user data dir's ACL applies.
pub(crate) fn write_file_atomic(
    path: &std::path::Path,
    bytes: &[u8],
    private: bool,
) -> Result<(), String> {
    use std::io::Write;
    let dir = path.parent().ok_or("file has no parent directory")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let part = dir.join(format!("{name}.{}.part", uuid::Uuid::now_v7()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let written = options
        .open(&part)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&part, path));
    written.map_err(|e| {
        let _ = std::fs::remove_file(&part);
        e.to_string()
    })
}
