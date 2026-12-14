use super::*;

// 原生代理没有旧 CLI 的订阅主题。只投影当前路径，父会话仍是事件和草稿的唯一所有者。
fn project(parent: &ConversationState, row: u64) -> Option<ConversationState> {
    let Row::Subagent {
        summary_text,
        status,
        started_at,
        subagent_type,
        ..
    } = parent.rows.get(&row)?
    else {
        return None;
    };
    let mut c = ConversationState {
        subscribed: true,
        phase: status.clone(),
        ..Default::default()
    };
    history::append_at(&mut c, TurnText::User(summary_text.clone()), *started_at);
    let mut text = format!("**{subagent_type}** · {status}");
    if let Some(p) = parent.worker_progress.get(&row) {
        for item in &p.nested {
            history::append_at(&mut c, item.clone(), None);
        }
        for step in p.activity_lines() {
            text.push_str(&format!("\n- {step}"));
        }
    }
    history::append_at(&mut c, TurnText::Assistant(text), None);
    if let Some(p) = parent.worker_progress.get(&row)
        && !p.reply.is_empty()
    {
        history::append_at(&mut c, TurnText::Assistant(p.reply.clone()), None);
    }
    Some(c)
}
impl AppState {
    pub(crate) fn worker_view_title(&self, sid: &str) -> Option<String> {
        if let Some(entry) = self.native_threads.entries.get(sid) {
            return Some(entry.title.clone());
        }
        let (_, parent) = self.child_owner.get(sid)?;
        let row: u64 = sid
            .strip_prefix("godex-worker:")?
            .rsplit_once('#')?
            .1
            .parse()
            .ok()?;
        let Row::Subagent { subagent_type, .. } = self.conversations.get(parent)?.rows.get(&row)?
        else {
            return None;
        };
        Some(subagent_type.clone())
    }

    pub(crate) fn enter_worker(
        &mut self,
        ws: &str,
        parent: &str,
        row: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let root = self.active.as_deref() == Some(parent);
        if self.active_ws_key().as_deref() != Some(ws)
            || !self.active.as_deref().is_some_and(is_native_id)
            || (!root && self.viewing_child.as_deref() != Some(parent))
        {
            return false;
        }
        let Some(c) = self.conversations.get(parent).and_then(|c| project(c, row)) else {
            return false;
        };
        if root {
            self.clear_subagent_view();
        }
        let id = format!("godex-worker:{parent}#{row}");
        self.child_owner
            .insert(id.clone(), (ws.into(), parent.into()));
        self.conversations.insert(id.clone(), c);
        self.viewing_child = Some(id);
        cx.notify();
        true
    }
    pub(super) fn refresh_worker_view(&mut self, sid: &str) {
        if self.active.as_deref() != Some(sid) {
            return;
        }
        let mut path = vec![];
        let mut current = self.viewing_child.as_deref();
        while let Some(child) = current.filter(|s| s.starts_with("godex-worker:")) {
            let Some((_, parent)) = self.child_owner.get(child) else {
                return;
            };
            let Some(row) = child.rsplit_once('#').and_then(|(_, v)| v.parse().ok()) else {
                return;
            };
            path.push((child.to_owned(), parent.clone(), row));
            current = Some(parent);
        }
        for (child, parent, row) in path.into_iter().rev() {
            if let Some(c) = self
                .conversations
                .get(&parent)
                .and_then(|c| project(c, row))
            {
                self.conversations.insert(child, c);
            }
        }
    }
}
