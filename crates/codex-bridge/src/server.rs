//! Private transport for the standalone server. The child owns all account data.
use crate::{Account, Catalog, Delegation, RateLimits, Session, StartedChild};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Error, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::{Duration, timeout};
use url::Url;

pub(crate) mod desktop;
pub(crate) mod explorer;
pub(crate) mod history;
pub(crate) mod media;
pub(crate) mod questions;
#[cfg(test)]
mod tests;
mod transport;
pub(crate) mod turn;

const MAX_REPLY: u64 = 16 * 1024 * 1024;
const RPC_TIMEOUT: Duration = Duration::from_secs(30);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// One private process generation. Only one request owner may read at a time.
pub struct Server {
    child: Child,
    connection: Connection<ChildStdout, ChildStdin>,
    children: BTreeMap<String, Arc<StartedChild>>,
}

struct Connection<R, W> {
    media: Vec<PathBuf>,

    desktop: desktop::DesktopTools,
    explorer: Option<explorer::Host>,
    input: W,
    output: BufReader<R>,
    session: Session,
    followups: Option<tokio::sync::mpsc::UnboundedReceiver<crate::Followup>>,
    poisoned: bool,
}

#[cfg(windows)]
async fn windows_powershell() -> Option<PathBuf> {
    // Store 的 WindowsApps\pwsh.exe 是执行别名，受限令牌启动它会报
    // CreateProcessAsUserW 错误 5。上游仅为提权沙箱和 MXC 替换别名。
    // 用原生桌面端的 shell 覆盖项选择独立安装，保留 PATH 和沙箱权限。
    for (base, exe) in [
        ("ProgramFiles", r"PowerShell\7\pwsh.exe"),
        (
            "SystemRoot",
            r"System32\WindowsPowerShell\v1.0\powershell.exe",
        ),
    ] {
        if let Some(dir) = std::env::var_os(base) {
            let path = PathBuf::from(dir).join(exe);
            if path.is_absolute() && tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_file()) {
                return Some(path);
            }
        }
    }
    None
}

impl Server {
    pub async fn start(bundle: &Path, data: &Path) -> Result<Self> {
        let exe = bundle.join(format!("codex-app-server{}", std::env::consts::EXE_SUFFIX));
        if !exe.is_absolute() || !data.is_absolute() {
            return Err(Error::other("Expected absolute Godex directories"));
        }
        let expected = data.join("codex");
        tokio::fs::create_dir_all(&expected).await?;
        let home = tokio::fs::canonicalize(&expected).await?;
        let root = tokio::fs::canonicalize(data).await?;
        // 上游通过 env::var 读取 CODEX_HOME，非 Unicode 会回退到默认账号。
        // 也不能把指向其他账号目录的链接作为独立预览目录。
        if home.to_str().is_none() || home != root.join("codex") {
            return Err(Error::other("Invalid isolated Codex home"));
        }
        let home = dunce::simplified(&home).to_owned();
        let mut command = Command::new(exe);
        command.env_clear();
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
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        #[cfg(windows)]
        {
            if let Some(shell) = windows_powershell().await {
                command.env("CODEX_POWERSHELL_PATH", shell);
            }
            // command/exec 从进程配置读取沙箱级别，线程级覆盖不会传递给独立命令。
            command
                .creation_flags(0x08000000) // CREATE_NO_WINDOW
                .args(["-c", r#"windows.sandbox="unelevated""#]);
        }
        let mut child = command
            .env("CODEX_HOME", &home)
            .current_dir(data)
            // 上游 thread/list 不支持按自定义来源筛选，使用原生 appServer 来源。
            .args(["--listen", "stdio://", "--session-source", "app-server"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| Error::other("Missing server stdin"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| Error::other("Missing server stdout"))?;
        let mut connection = Connection::initialize(output, input, home).await?;
        connection.explorer = Some(explorer::Host::new(bundle, data));
        Ok(Self {
            child,
            connection,
            children: BTreeMap::new(),
        })
    }

    pub async fn account(&mut self) -> Result<Account> {
        let request = self.connection.session.account()?;
        Account::parse(&self.connection.rpc(request).await?)
    }

    /// Call after account/read reports a signed-in ChatGPT account.
    pub async fn rate_limits(&mut self) -> Result<RateLimits> {
        self.connection.rate_limits().await
    }

    pub async fn catalog(&mut self) -> Result<Catalog> {
        self.connection.catalog().await
    }

    // 可继续的审查员使用独立持久线程；恢复时重新校验账号、身份和所有只读限制。
    async fn worker_thread(
        &mut self,
        workspace: &Path,
        profile: &Delegation,
        resume: Option<String>,
    ) -> Result<StartedChild> {
        let path = tokio::fs::canonicalize(workspace).await?;
        let root = dunce::simplified(&path);
        let cwd = root
            .to_str()
            .ok_or_else(|| Error::other("Invalid workspace"))?;
        let child = profile.child(&self.catalog().await?, None, true)?;
        let mut params = child.start_params(cwd);
        let method = if let Some(id) = &resume {
            self.connection.check_worker(id, root).await?;
            let fields = params.as_object_mut().unwrap();
            for key in ["ephemeral", "dynamicTools", "cwd"] {
                fields.remove(key);
            }
            params["threadId"] = json!(id);
            params["excludeTurns"] = json!(true);
            "thread/resume"
        } else {
            params["ephemeral"] = json!(false);
            params["threadSource"] = json!("subagent");
            "thread/start"
        };
        let request = self.connection.session.request(method, params)?;
        let reply = self.connection.rpc(request).await?;
        let started = child.verify_persistence(&reply, root.into(), None, false)?;
        if resume.is_some_and(|id| id != started.id)
            || reply["thread"]["threadSource"] != "subagent"
            || reply["modelProvider"] != "openai"
        {
            return Err(Error::other("Worker identity mismatch"));
        }
        Ok(started)
    }

    /// Host-only admission of a first-level child. No turn is started.
    pub async fn start_child(
        &mut self,
        workspace: &Path,
        profile: &Delegation,
        restricted: bool,
    ) -> Result<Arc<StartedChild>> {
        if !workspace.is_absolute() || !tokio::fs::metadata(workspace).await?.is_dir() {
            return Err(Error::other("Expected an absolute workspace directory"));
        }
        let canonical = tokio::fs::canonicalize(workspace).await?;
        self.admit(
            dunce::simplified(&canonical).to_owned(),
            profile,
            None,
            restricted,
        )
        .await
    }

    /// The caller cannot supply a different workspace or claim a parent by ID.
    pub async fn start_leaf(
        &mut self,
        parent: &Arc<StartedChild>,
        profile: &Delegation,
    ) -> Result<Arc<StartedChild>> {
        if !self
            .children
            .get(&parent.id)
            .is_some_and(|registered| Arc::ptr_eq(registered, parent))
        {
            return Err(Error::other("Unknown parent or stale server generation"));
        }
        self.admit(parent.workspace.clone(), profile, Some(parent), true)
            .await
    }

    async fn admit(
        &mut self,
        workspace: PathBuf,
        profile: &Delegation,
        parent: Option<&StartedChild>,
        restricted: bool,
    ) -> Result<Arc<StartedChild>> {
        let catalog = self.catalog().await?;
        let child = profile.child(&catalog, parent.map(|p| &p.child), restricted)?;
        let cwd = workspace
            .to_str()
            .ok_or_else(|| Error::other("Invalid workspace path"))?;
        let request = self
            .connection
            .session
            .request("thread/start", child.start_params(cwd))?;
        let reply = self.connection.rpc(request).await?;
        // 服务端可能已经启动线程。校验失败时终止本代连接，不重试不确定的创建请求。
        self.connection.poisoned = true;
        let started = Arc::new(child.verify(&reply, workspace, parent.map(|p| p.id.clone()))?);
        if self.children.contains_key(&started.id) {
            return Err(Error::other("Server reused a live thread ID"));
        }
        self.children.insert(started.id.clone(), started.clone());
        self.connection.poisoned = false;
        Ok(started)
    }

    /// Send the validated URL only to the browser. Discard this server if
    /// interrupted. Dropping it stops the private process and login listener.
    pub async fn login(&mut self, open: impl FnOnce(String) -> Result<()>) -> Result<()> {
        self.children.clear();
        self.connection.login(open).await
    }

    pub async fn logout(&mut self) -> Result<()> {
        self.children.clear();
        self.connection.logout().await
    }

    pub async fn shutdown(mut self) -> Result<()> {
        if self.connection.poisoned {
            return self.child.kill().await;
        }
        drop(self.connection.input);
        match timeout(Duration::from_secs(5), self.child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            Ok(Ok(_)) => Err(Error::other("Server exited unsuccessfully")),
            Ok(Err(err)) => Err(err),
            Err(_) => self.child.kill().await,
        }
    }
}

impl<R: AsyncRead + Unpin, W: AsyncWrite + Unpin> Connection<R, W> {
    async fn initialize(output: R, input: W, home: PathBuf) -> Result<Self> {
        let mut server = Self {
            input,
            output: BufReader::new(output),
            session: Session::new(home),
            desktop: Default::default(),
            media: vec![],
            followups: None,
            poisoned: false,
            explorer: None,
        };
        let init = server.session.initialize()?;
        let response = server.rpc(init).await?;
        let ready = server.session.accept_initialization(&response)?;
        timeout(RPC_TIMEOUT, server.send(&ready)).await??;
        Ok(server)
    }

    async fn rate_limits(&mut self) -> Result<RateLimits> {
        let request = self.session.rate_limits()?;
        RateLimits::parse(&self.rpc(request).await?)
    }

    async fn login(&mut self, open: impl FnOnce(String) -> Result<()>) -> Result<()> {
        let request = self.session.login()?;
        let reply = self.rpc(request).await?;
        // 中断读取可能已消费半行数据，必须换进程，避免迟到的登录结果污染下一次请求。
        self.poisoned = true;
        let id = reply["loginId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| Error::other("Missing login ID"))?;
        let result = async {
            let url = authorization_url(&reply)?;
            open(url).map_err(|_| Error::other("Could not open sign-in page"))?;
            timeout(LOGIN_TIMEOUT, self.wait_for_login(id))
                .await
                .map_err(|_| Error::other("Sign-in timed out"))?
        }
        .await;
        match result {
            Ok(success) => {
                self.poisoned = false;
                if success {
                    Ok(())
                } else {
                    Err(Error::other("ChatGPT sign-in failed"))
                }
            }
            Err(error) => {
                // Best effort only. The owner closes this process on failure.
                let cancel = self.session.cancel_login(id)?;
                let _ = timeout(Duration::from_secs(1), self.send(&cancel)).await;
                Err(error)
            }
        }
    }

    async fn wait_for_login(&mut self, id: &str) -> Result<bool> {
        loop {
            let event = self.receive().await?;
            if event["method"] == "account/login/completed" && event["params"]["loginId"] == id {
                return event["params"]["success"]
                    .as_bool()
                    .ok_or_else(|| Error::other("Invalid sign-in notification"));
            }
        }
    }

    async fn logout(&mut self) -> Result<()> {
        let request = self.session.logout()?;
        if !self.rpc(request).await?.is_object() {
            return Err(Error::other("Invalid sign-out response"));
        }
        Ok(())
    }

    async fn catalog(&mut self) -> Result<Catalog> {
        let mut catalog = Catalog::default();
        let mut cursor = None;
        let mut seen = BTreeSet::new();
        loop {
            let request = self.session.models(cursor.as_deref())?;
            cursor = catalog.append(&self.rpc(request).await?)?;
            match &cursor {
                None => return Ok(catalog),
                Some(key) if !seen.insert(key.clone()) => {
                    return Err(Error::other("Repeated model list cursor"));
                }
                _ => {}
            }
        }
    }
}

fn authorization_url(reply: &Value) -> Result<String> {
    let invalid = || Error::other("Unexpected ChatGPT authorization URL");
    let raw = reply["authUrl"].as_str().ok_or_else(invalid)?;
    if reply["type"] != "chatgpt"
        || !raw.starts_with("https://auth.openai.com/oauth/authorize?")
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid());
    }
    let url = Url::parse(raw).map_err(|_| invalid())?;
    let mut redirects = url.query_pairs().filter(|(key, _)| key == "redirect_uri");
    // The pinned server binds only these two registered loopback endpoints.
    if url.fragment().is_some()
        || !matches!(
            redirects.next().map(|(_, value)| value).as_deref(),
            Some("http://127.0.0.1:1455/auth/callback" | "http://127.0.0.1:1457/auth/callback")
        )
        || redirects.next().is_some()
    {
        return Err(invalid());
    }
    Ok(url.to_string())
}
