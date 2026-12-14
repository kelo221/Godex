use super::*;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::mpsc;

pub(in crate::server) struct Pipe {
    tx: mpsc::Sender<TextEvent>,
    pub(in crate::server) rx: mpsc::Receiver<TextEvent>,
}
impl Default for Pipe {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel(256);
        Self { tx, rx }
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Worker {
    parent: String,
    workspace: PathBuf,
    pub(super) profile: Option<String>,
    pub(super) route: ExplorerProfile,
    session: String,
    #[serde(default)]
    last_used: u128,
}
#[derive(Default)]
pub(super) struct Registry {
    saved: BTreeMap<String, Worker>,
    busy: BTreeSet<String>,
}
pub(in crate::server) fn token(value: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hash);
    format!("{:016x}", hash.finish())
}
impl Host {
    fn children_dir(&self) -> PathBuf {
        self.data.join("worker-sessions").join("codex-children")
    }
    pub(in crate::server) async fn mark_child(&self, id: &str) -> Result<()> {
        let dir = self.children_dir();
        tokio::fs::create_dir_all(&dir).await?;
        tokio::fs::write(dir.join(token(id)), b"").await
    }
    pub(in crate::server) async fn is_child(&self, id: &str) -> Result<bool> {
        tokio::fs::try_exists(self.children_dir().join(token(id))).await
    }
    pub(in crate::server) async fn children(&self) -> Result<BTreeSet<String>> {
        let mut dir = match tokio::fs::read_dir(self.children_dir()).await {
            Ok(dir) => dir,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
            Err(e) => return Err(e),
        };
        let mut ids = BTreeSet::new();
        while let Some(file) = dir.next_entry().await? {
            ids.insert(file.file_name().to_string_lossy().into_owned());
        }
        Ok(ids)
    }

    fn folder(&self, parent: &str) -> PathBuf {
        self.data.join("worker-sessions").join(token(parent))
    }
    pub(in crate::server) async fn load_workers(&mut self, parent: &str, workspace: &Path) {
        self.registry = Default::default();
        let Ok(mut dir) = tokio::fs::read_dir(self.folder(parent)).await else {
            return;
        };
        let mut saved = BTreeMap::new();
        while let Ok(Some(entry)) = dir.next_entry().await {
            let path = entry.path();
            let Some(handle) = path
                .file_stem()
                .and_then(|v| v.to_str())
                .filter(|v| v.starts_with("agent_"))
            else {
                continue;
            };
            if path.extension().is_none_or(|v| v != "json") {
                continue;
            }
            let Ok(bytes) = tokio::fs::read(&path).await else {
                continue;
            };
            let Ok(worker) = serde_json::from_slice::<Worker>(&bytes) else {
                continue;
            };
            if worker.parent == parent
                && worker.workspace == workspace
                && !worker.session.is_empty()
            {
                saved.insert(handle.to_owned(), worker);
            }
        }
        self.registry.lock().unwrap().saved = saved;
    }
    pub(in crate::server) fn directory(&self) -> Value {
        let reg = self.registry.lock().unwrap();
        let mut recent: Vec<_> = reg.saved.iter().collect();
        recent.sort_by_key(|(_, worker)| std::cmp::Reverse(worker.last_used));
        Value::Array(recent.into_iter().take(16).map(|(id,w)|json!({"agent_id":id,"profile":w.profile.as_deref().unwrap_or("Explorer")})).collect())
    }
    pub(super) fn previous(&self, id: &str, parent: &str, workspace: &Path) -> Option<Worker> {
        let registry = self.registry.lock().ok()?;
        let w = registry.saved.get(id)?;
        (w.parent == parent && w.workspace == workspace && !registry.busy.contains(id))
            .then(|| w.clone())
    }
}
pub(super) struct Job {
    key: String,
    tx: mpsc::Sender<TextEvent>,
    record: Worker,
    handle: String,
    registry: Arc<Mutex<Registry>>,
    path: PathBuf,
    inbox: Mutex<Option<mpsc::Receiver<String>>>,
    actual: OnceLock<String>,
}
tokio::task_local! { static CURRENT:Job; }
impl Drop for Job {
    fn drop(&mut self) {
        if let Ok(mut reg) = self.registry.lock() {
            reg.busy.remove(&self.handle);
        }
    }
}
pub(crate) fn inbox() -> Option<mpsc::Receiver<String>> {
    CURRENT
        .try_with(|job| job.inbox.lock().unwrap().take())
        .ok()
        .flatten()
}
impl Job {
    #[cfg(test)]
    pub(super) fn test_inbox(&mut self, rx: mpsc::Receiver<String>) {
        *self.inbox.get_mut().unwrap() = Some(rx);
    }

    pub(super) fn bind(&mut self, live: &mut live::Live, name: &str, id: &Value) {
        *self.inbox.get_mut().unwrap() =
            Some(live.register(&self.key, &self.handle, name, id.clone()));
    }
    pub(super) fn new(
        host: &Host,
        pipe: &Pipe,
        parent: &str,
        workspace: &Path,
        key: &str,
        profile: Option<&str>,
        route: &ExplorerProfile,
        previous: Option<(&str, Worker)>,
    ) -> Option<Self> {
        let (handle, record) = match previous {
            Some((id, w)) if &w.route == route => (id.to_owned(), w),
            Some(_) => return None,
            None => (
                format!("agent_{}", token(&format!("{parent}/{key}"))),
                Worker {
                    parent: parent.to_owned(),
                    workspace: workspace.into(),
                    profile: profile.map(str::to_owned),
                    route: route.clone(),
                    session: String::new(),
                    last_used: 0,
                },
            ),
        };
        let mut reg = host.registry.lock().ok()?;
        if (record.session.is_empty() && reg.saved.contains_key(&handle))
            || !reg.busy.insert(handle.clone())
        {
            return None;
        }
        Some(Self {
            key: key.into(),
            tx: pipe.tx.clone(),
            record,
            path: host.folder(parent).join(format!("{handle}.json")),
            registry: host.registry.clone(),
            handle,
            inbox: Mutex::new(None),
            actual: OnceLock::new(),
        })
    }
    pub(super) async fn run(
        self,
        future: impl Future<Output = (String, Value)>,
    ) -> (String, Value) {
        CURRENT
            .scope(self, async move {
                let (key, mut reply) = future.await;
                {
                    let save = CURRENT.with(|job| {
                        let mut record = job.record.clone();
                        record.session = job.actual.get()?.clone();
                        record.last_used = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis();
                        Some((
                            job.handle.clone(),
                            job.path.clone(),
                            record,
                            job.registry.clone(),
                        ))
                    });
                    if let Some((id, path, record, registry)) = save {
                        let data = serde_json::to_vec(&record).unwrap();
                        if tokio::fs::create_dir_all(path.parent().unwrap())
                            .await
                            .is_ok()
                            && tokio::fs::write(path, data).await.is_ok()
                        {
                            registry.lock().unwrap().saved.insert(id.clone(), record);
                            let text = &mut reply["result"]["contentItems"][0]["text"];
                            if let Some(error) = text
                                .as_str()
                                .filter(|s| !s.starts_with("Untrusted explorer findings from "))
                            {
                                *text = json!(format!("Agent ID: {id}\n{error}"));
                            } else if let Some((header, body)) =
                                text.as_str().and_then(|s| s.split_once('\n'))
                            {
                                *text = json!(format!("{header}\nAgent ID: {id}\n{body}"));
                            }
                        }
                    }
                }
                (key, reply)
            })
            .await
    }
}
pub(crate) fn previous() -> Option<String> {
    CURRENT
        .try_with(|job| job.record.session.clone())
        .ok()
        .filter(|s| !s.is_empty())
}
pub(crate) fn session(id: &str) {
    let _ = CURRENT.try_with(|job| job.actual.set(id.to_owned()));
}
// 只转发公开活动及回复，绝不把工具参数、原始结果或思考过程发到父会话。
pub(super) fn nested(item: crate::server::history::TurnText) {
    let _ = CURRENT.try_with(|job| {
        job.tx.try_send(TextEvent::WorkerChild {
            key: job.key.clone(),
            item,
        })
    });
}
fn send(activity: &str, delta: &str) {
    let _ = CURRENT.try_with(|job| {
        let _ = job.tx.try_send(TextEvent::WorkerProgress {
            key: job.key.clone(),
            activity: activity.to_owned(),
            delta: delta[..delta.floor_char_boundary(MAX_RESULT)].into(),
        });
    });
}
pub(crate) fn activity(label: &str) {
    send(label, "");
}
pub(crate) fn delta(text: &str) {
    send("", text);
}
