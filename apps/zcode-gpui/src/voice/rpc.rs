//! GPUI admission, event dispatch and conversation fallbacks for desktop voice.

#[cfg(not(target_os = "android"))]
use super::process::{SpeechLine, Worker};
use super::rules::{self, RejectReason};
use super::{VoiceStatus, settings};
use crate::app::store::AppState;
use crate::shared::voice_settings::VoiceSettings;
#[cfg(not(target_os = "android"))]
use futures::StreamExt;
use gpui::Context;
use serde_json::{Value, json};

/// Conversation state captured before a frame applies.
pub(crate) struct VoiceBefore {
    session_id: String,
    first_load: bool,
    phase: String,
}

impl AppState {
    /// Answers `interaction/speak` on the desktop. Returns false without a
    /// voice service so `reverse_rpc` replies `unavailable`.
    pub(crate) fn route_voice_rpc(
        &mut self,
        ws_key: &str,
        id: &Value,
        method: &str,
        params: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if method != "interaction/speak" {
            return false;
        }
        if self.voice.is_none() {
            return false;
        };
        let session_id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let message = params
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let kind = params.get("kind").and_then(Value::as_str).unwrap_or("");
        let result = match self.admit_speech(session_id, message, kind, cx) {
            Ok(()) => json!({ "accepted": true }),
            Err(reason) => json!({ "accepted": false, "reason": reason.as_str() }),
        };
        if let Some(ws) = self.ws_mut(ws_key) {
            ws.send_line(json!({ "id": id, "result": result }).to_string());
        }
        cx.notify();
        true
    }

    pub(crate) fn admit_speech(
        &mut self,
        session_id: &str,
        message: &str,
        kind: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), RejectReason> {
        let settings = settings(cx);
        let active = self
            .voice
            .as_ref()
            .ok_or(RejectReason::Unavailable)?
            .window_active;
        rules::speak_gate(&settings, active)?;
        let message = message.trim();
        if message.is_empty() || message.encode_utf16().count() > 300 {
            return Err(RejectReason::Unavailable);
        }
        self.voice_announce(message, &settings, cx)?;
        if let Some(voice) = self.voice.as_mut() {
            voice.ledger.spoke(session_id, kind);
        }
        Ok(())
    }

    /// Never queue a line for which the agent received an unavailable result.
    /// Settings Test voice calls voice_say directly so it can retry a failed engine.
    fn voice_announce(
        &mut self,
        text: &str,
        settings: &VoiceSettings,
        cx: &mut Context<Self>,
    ) -> Result<(), RejectReason> {
        if self
            .voice
            .as_ref()
            .is_some_and(|v| matches!(v.status, VoiceStatus::Failed { .. }))
        {
            return Err(RejectReason::Unavailable);
        }
        self.voice_say(text, settings, cx)
    }

    #[cfg(target_os = "android")]
    pub(crate) fn voice_say(
        &mut self,
        _: &str,
        _: &VoiceSettings,
        _: &mut Context<Self>,
    ) -> Result<(), RejectReason> {
        Err(RejectReason::Unavailable)
    }

    #[cfg(not(target_os = "android"))]
    pub(crate) fn voice_say(
        &mut self,
        text: &str,
        settings: &VoiceSettings,
        cx: &mut Context<Self>,
    ) -> Result<(), RejectReason> {
        let voice = self.voice.as_mut().ok_or(RejectReason::Unavailable)?;
        if voice.worker.is_none() {
            let (tx, mut rx) = futures::channel::mpsc::unbounded();
            voice.generation += 1;
            let worker = Worker::spawn(voice.generation, tx).map_err(|error| {
                voice.status = VoiceStatus::Failed {
                    code: "worker".into(),
                    message: format!("Voice worker could not start: {error}"),
                };
                RejectReason::Unavailable
            })?;
            voice.worker = Some(worker);
            cx.spawn(async move |this, cx| {
                while let Some((generation, event)) = rx.next().await {
                    if this
                        .update(cx, |state, cx| {
                            if let Some(voice) = state.voice.as_mut()
                                && voice.apply_worker_event(generation, event)
                            {
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        voice.next_id += 1;
        let line = SpeechLine::new(voice.generation, voice.next_id, text, settings);
        if !voice
            .worker
            .as_ref()
            .is_some_and(|worker| worker.enqueue(line))
        {
            voice.shutdown();
            voice.status = VoiceStatus::Failed {
                code: "worker".into(),
                message: "Voice worker stopped unexpectedly".into(),
            };
            return Err(RejectReason::Unavailable);
        }
        voice.pending.insert(voice.next_id);
        if matches!(
            voice.status,
            VoiceStatus::NotStarted | VoiceStatus::Failed { .. }
        ) {
            voice.status = VoiceStatus::Loading;
        }
        Ok(())
    }

    pub(crate) fn voice_stop(&mut self) {
        if let Some(voice) = self.voice.as_mut() {
            voice.stop();
        }
    }

    pub(crate) fn set_voice_window_active(&mut self, active: bool) {
        if let Some(voice) = self.voice.as_mut() {
            voice.window_active = active;
        }
    }

    pub(crate) fn voice_before_frame(&self, topic: &str) -> Option<VoiceBefore> {
        self.voice.as_ref()?;
        let session_id = topic.strip_prefix("conversation/")?;
        let conversation = self.conversations.get(session_id);
        Some(VoiceBefore {
            session_id: session_id.to_string(),
            first_load: !conversation.is_some_and(|c| c.subscribed),
            phase: conversation.map(|c| c.phase.clone()).unwrap_or_default(),
        })
    }

    /// Turn starts reset "spoke this turn"; newly shown prompts get a
    /// fallback line when the agent hasn't spoken this turn.
    pub(crate) fn voice_after_frame(
        &mut self,
        before: Option<VoiceBefore>,
        cx: &mut Context<Self>,
    ) {
        let Some(before) = before else { return };
        let Some(conversation) = self.conversations.get(&before.session_id) else {
            return;
        };
        let starts = rules::starts_turn(&before.phase, &conversation.phase);
        if starts && let Some(voice) = self.voice.as_mut() {
            voice.ledger.turn_started(&before.session_id);
        }
        self.voice_pending(&before.session_id, before.first_load, cx);
    }

    pub(crate) fn voice_pending(&mut self, sid: &str, first_load: bool, cx: &mut Context<Self>) {
        let Some(chat) = self.conversations.get(sid) else {
            return;
        };
        let Some(voice) = self.voice.as_mut() else {
            return;
        };
        let Some(kind) = voice
            .ledger
            .fallback_for(sid, &chat.pending_interactions, first_load)
        else {
            return;
        };
        let settings = settings(cx);
        if rules::speak_gate(&settings, voice.window_active).is_ok() {
            let _ = self.voice_announce(kind.line(), &settings, cx);
        }
    }
}
