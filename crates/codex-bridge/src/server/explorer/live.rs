use super::*;
use tokio::sync::mpsc;

struct Running {
    handle: String,
    name: String,
    id: Option<Value>,
    tx: mpsc::Sender<String>,
    unconfirmed: bool,
}
#[derive(Default)]
pub(in crate::server) struct Live {
    running: BTreeMap<String, Running>,
    finished: BTreeMap<String, Value>,
    pub(super) controls: BTreeSet<String>,
}
pub(super) fn handle(p: &Value) -> Option<&str> {
    let a = &p["arguments"];
    if p["tool"] == "SendMessage" {
        a["agent_id"].as_str()
    } else {
        a["task"]
            .as_str()?
            .trim_start()
            .strip_prefix("@resume:")?
            .lines()
            .next()
            .map(str::trim)
    }
}
impl Live {
    pub(super) fn register(
        &mut self,
        key: &str,
        handle: &str,
        name: &str,
        id: Value,
    ) -> mpsc::Receiver<String> {
        let (tx, rx) = mpsc::channel(1);
        self.finished.remove(handle);
        self.running.insert(
            key.into(),
            Running {
                handle: handle.into(),
                name: name.into(),
                id: Some(id),
                tx,
                unconfirmed: false,
            },
        );
        rx
    }
    // 父模型等待工具结果时无法处理用户引导。只在父回合确认引导后释放原请求，任务仍由同一回合持有。
    pub(in crate::server) fn release(&mut self) -> Vec<Value> {
        self.running.values_mut().filter_map(|r|Some(reply(r.id.take()?,true,format!("Still running: {}. Agent ID: {}. No findings yet. Use SendMessage with a correction or @wait to collect this worker before finishing. Never launch a replacement.",r.name,r.handle)))).collect()
    }
    pub(in crate::server) fn observe(&mut self, event: &TextEvent) {
        if let TextEvent::WorkerProgress { key, activity, .. } = event
            && activity == "Correction accepted"
            && let Some(r) = self.running.get_mut(key)
        {
            r.unconfirmed = false;
        }
    }
    pub(in crate::server) fn finish(&mut self, key: &str, mut result: Value) -> Option<Value> {
        let r = self.running.remove(key)?;
        if r.unconfirmed {
            result = reply(
                Value::Null,
                false,
                format!(
                    "Agent ID: {}\nCorrection not confirmed. Check the original worker result. Do not retry automatically.",
                    r.handle
                ),
            );
        }
        self.finished.insert(r.handle, result.clone());
        result["id"] = r.id?;
        Some(result)
    }
}
impl Calls {
    pub(in crate::server) fn steer(
        &mut self,
        msg: &Value,
        thread: &str,
        turn: &str,
    ) -> Option<Option<Value>> {
        let p = &msg["params"];
        let target = handle(p)?;
        let (profile, text) = task(p)?;
        let wait = text.trim() == "@wait";
        let running = self
            .live
            .running
            .iter()
            .find(|(_, r)| r.handle == target)
            .map(|(key, _)| key.clone());
        if self.live.controls.len() >= 16 || (running.is_none() && !wait) {
            return None;
        }
        self.validate_call(msg, thread, turn)?;
        self.live.controls.insert(p["callId"].as_str()?.into());
        let id = msg["id"].clone();
        let Some(key) = running else {
            let mut result = self.live.finished.get(target)?.clone();
            result["id"] = id;
            return Some(Some(result));
        };
        let r = self.live.running.get_mut(&key)?;
        if profile.is_some_and(|name| r.name.split(" · ").next() != Some(name))
            || r.id.is_some()
            || (!wait && (r.unconfirmed || r.tx.try_send(text.into()).is_err()))
        {
            return Some(Some(reply(
                id,
                false,
                "Worker busy, profile mismatch or already stopped. Correction was not sent.".into(),
            )));
        }
        r.unconfirmed |= !wait;
        r.id = Some(id);
        Some(None)
    }
}
