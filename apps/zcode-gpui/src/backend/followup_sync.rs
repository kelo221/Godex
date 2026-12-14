//! Writes the `gpuiFollowupMode` preference into running sessions
//! (COMPOSER_PARITY.md "Follow-up delivery preference"). The session's
//! `config.followupMode` stays the only truth the composer and phone read; this
//! is just its default writer.

use crate::app::store::AppState;
use crate::backend::workspace::CommandCtx;
use serde_json::json;

impl AppState {
    /// One conversation, after a frame was applied to it.
    pub(crate) fn reconcile_followup_mode(&mut self, sid: &str, cx: &gpui::App) {
        let want = crate::shared::followup_setting::preferred_followup_mode(cx);
        self.reconcile_followup_to(sid, want);
    }

    /// Every mirrored conversation, after the preference changed.
    pub(crate) fn reconcile_followup_modes(&mut self, cx: &gpui::App) {
        let want = crate::shared::followup_setting::preferred_followup_mode(cx);
        let sids: Vec<String> = self.conversations.keys().cloned().collect();
        for sid in sids {
            self.reconcile_followup_to(&sid, want);
        }
    }

    pub(crate) fn reconcile_followup_to(&mut self, sid: &str, want: &'static str) {
        // 手机端从不写入：两台设备偏好不同时会来回改同一会话。
        if self.phone_client.enabled {
            return;
        }
        let Some(conv) = self.conversations.get_mut(sid) else {
            return;
        };
        if conv.config.followup_mode == want {
            // 投影已确认；以后被重置（如后端重启）时可以再次写入。
            conv.followup_requested = None;
            return;
        }
        // 只写运行中的会话：路由只在运行时起作用，且此时运行时一定已加载；
        // 空闲会话写入可能命中已卸载的运行时。
        if !conv.phase_running() {
            // 每次运行最多尝试一次：失败、或后端重启丢掉了未回执的请求时，
            // 标记不能一直卡住，下一次运行再写（评审发现：否则重置后永不补写）。
            conv.followup_requested = None;
            return;
        }
        // config 尚未镜像时不猜。
        if !conv.subscribed
            || !conv.revision_known
            || conv.config.followup_mode.is_empty()
            // 本次运行已发出同值请求时不重发；失败后 resync 也不会循环重试。
            || conv.followup_requested == Some(want)
        {
            return;
        }
        let topic = format!("conversation/{sid}");
        let Some(ws_key) = self.ws_for_topic(&topic) else {
            return;
        };
        // 只写侧边栏里的顶层会话；子代理对话由父会话通过 SendMessage 引导。
        if !self
            .ws(&ws_key)
            .is_some_and(|w| w.sessions.iter().any(|s| s.session_id == sid))
        {
            return;
        }
        if let Some(conv) = self.conversations.get_mut(sid) {
            conv.followup_requested = Some(want);
        }
        self.send_session_command(
            &ws_key,
            CommandCtx::new(sid, "setFollowupMode", json!({ "mode": want })).cas(),
        );
    }
}

#[cfg(test)]
#[path = "followup_sync_tests.rs"]
mod tests;
