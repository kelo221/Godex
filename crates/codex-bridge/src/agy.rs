//! Optional Antigravity integration. The official executable owns login,
//! model resolution, quota and session storage. Never read a credential file.
use serde_json::Value;
use std::{
    env,
    io::{Error, ErrorKind, Result},
    path::PathBuf,
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

mod turn;
pub use turn::text_turn;
pub(crate) use turn::{PermissionBlocked, scoped_turn};
#[cfg(test)]
mod tests;

pub type Quota = (String, u8, Option<String>);

#[derive(Default)]
pub struct Snapshot {
    pub models: Vec<(String, String)>,
    pub quota: Vec<Quota>,
}

async fn executable() -> Result<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    let mut candidates: Vec<_> = env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .collect();
    // 从资源管理器启动时 PATH 可能仍是安装前的旧值。
    #[cfg(windows)]
    if let Some(base) = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        candidates.push(base.join("agy/bin"));
    }
    for dir in candidates {
        let path = dir.join(if cfg!(windows) { "agy.exe" } else { "agy" });
        if tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_file()) {
            return Ok(path);
        }
    }
    Err(Error::new(
        ErrorKind::NotFound,
        "Install the Antigravity CLI (agy)",
    ))
}

async fn command() -> Result<Command> {
    let mut command = Command::new(executable().await?);
    command.env_clear().kill_on_drop(true);
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "TEMP",
        "TMP",
        "TMPDIR",
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "LANG",
        "LC_ALL",
        "USER",
        "USERNAME",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "SYSTEMDRIVE",
        "HOMEDRIVE",
        "HOMEPATH",
    ] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    Ok(command)
}

#[cfg(windows)]
fn hide_query(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW 只约束直接启动的进程。给目录查询分配隐藏控制台，普通子命令可继承它，避免另开窗口。
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    const SW_HIDE: u16 = 0;
    command
        .as_std_mut()
        .creation_flags(CREATE_NEW_CONSOLE)
        .show_window(SW_HIDE);
}

async fn query(args: &[&str]) -> Result<Vec<u8>> {
    const LIMIT: u64 = 1024 * 1024;
    let mut cmd = command().await?;
    #[cfg(windows)]
    hide_query(&mut cmd);
    let mut child = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    timeout(Duration::from_secs(20), async {
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .ok_or_else(|| Error::other("Missing agy output"))?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() as u64 > LIMIT || !child.wait().await?.success() {
            return Err(Error::other("Antigravity query failed"));
        }
        Ok(bytes)
    })
    .await?
}

pub async fn models() -> Result<Vec<(String, String)>> {
    parse_models(&query(&["models"]).await?)
}

pub async fn discover() -> Result<Snapshot> {
    let models = models().await?;
    // 老版本可能没有 usage 子命令，不能因此禁用已验证的模型。
    let quota = query(&["usage", "--json"])
        .await
        .map(|bytes| parse_quota(&bytes))
        .unwrap_or_default();
    Ok(Snapshot { models, quota })
}

fn parse_models(data: &[u8]) -> Result<Vec<(String, String)>> {
    let mut seen = std::collections::HashSet::new();
    let models: Vec<_> = std::str::from_utf8(data)
        .map_err(Error::other)?
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(id, name)| (id.trim(), name.trim()))
        .filter(|(id, name)| {
            !id.is_empty()
                && id.len() <= 256
                && !id.starts_with('-')
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
                && !name.is_empty()
                && name.len() <= 256
                && !name.chars().any(char::is_control)
                && seen.insert(*id)
        })
        .take(512)
        .map(|(id, name)| (id.to_owned(), name.to_owned()))
        .collect();
    if models.is_empty() {
        return Err(Error::other("No agy models were reported"));
    }
    Ok(models)
}

fn parse_quota(bytes: &[u8]) -> Vec<Quota> {
    let Ok(data) = serde_json::from_slice::<Value>(bytes) else {
        return vec![];
    };
    if data["command"]["name"] != "usage" || data["status"].as_str().is_some_and(|s| s != "SUCCESS")
    {
        return vec![];
    }
    let mut rows = vec![];
    for group in data["command"]["data"]["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .take(16)
    {
        let Some(name) = group["name"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 120)
        else {
            continue;
        };
        for bucket in group["buckets"].as_array().into_iter().flatten().take(8) {
            let Some(window) = bucket["window"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 32)
            else {
                continue;
            };
            let Some(fraction) = bucket["remaining_fraction"]
                .as_f64()
                .filter(|n| (0.0..=1.0).contains(n))
            else {
                continue;
            };
            let reset = bucket["reset_time"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 64)
                .map(str::to_owned);
            rows.push((
                format!("{name} · {window}"),
                (fraction * 100.).round() as u8,
                reset,
            ));
        }
    }
    rows
}
