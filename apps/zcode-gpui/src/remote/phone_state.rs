//! Phone build (`remote-client`): `AppState` starts without local agents,
//! takes its workspace list from the paired desktop and connects each
//! workspace through `remote::client::connect`.

use crate::app::store::AppState;
use crate::remote::client::{LinkError, REPAIR_REQUIRED, RemoteTarget, list_workspaces, pair};
use crate::remote::link::PairLink;
use gpui::{AppContext, Context};
use std::collections::HashSet;
use std::time::{Duration, Instant};

const LINK_POLL: Duration = Duration::from_millis(500);
const LIST_RETRY: Duration = Duration::from_secs(5);
const MAX_RECONNECT_DELAY_MS: u64 = 15_000;

#[derive(Default)]
pub(crate) struct PhoneClient {
    /// True on the phone build: workspaces come from the desktop.
    pub(crate) enabled: bool,
    pub(crate) target: Option<RemoteTarget>,
    pub(crate) status: String,
    /// Bumped when the pairing changes, so a stale list fetch is ignored.
    generation: u64,
    /// A list fetch (or its offline retry loop) is running.
    pub(super) list_in_flight: bool,
    /// When the periodic list refresh is due; `None` until a list arrived.
    pub(super) next_refresh: Option<Instant>,
    /// The desktop refused this pairing with `repair_required`; only a new
    /// link fixes it, so no refresh runs (and adds failures) until then.
    pub(super) repair_required: bool,
    /// Workspaces the warm pass already started for this pairing.
    pub(super) warmed: HashSet<String>,
}

pub(crate) const NOT_PAIRED: &str = "Not paired with a desktop. On the desktop, open Settings › Phone, turn it on and scan the QR code with this phone.";

fn device_name() -> String {
    if cfg!(target_os = "android") {
        "Android phone".into()
    } else {
        "Phone".into()
    }
}

impl AppState {
    pub(crate) fn start_remote_client(&mut self, cx: &mut Context<Self>) {
        self.phone_client.enabled = true;
        self.phone_client.target = RemoteTarget::load();
        match self.phone_client.target.clone() {
            Some(target) => self.fetch_remote_workspaces(target, cx),
            None => {
                self.phone_client.status = "not paired".into();
                self.push_error(NOT_PAIRED.into());
            }
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LINK_POLL).await;
                let alive = this
                    .update(cx, |state, cx| {
                        if let Some(link) = crate::remote::take_pending_link() {
                            state.pair_with_link(&link, cx);
                        }
                        if state.workspace_refresh_due(Instant::now())
                            && let Some(target) = state.phone_client.target.clone()
                        {
                            state.fetch_remote_workspaces(target, cx);
                        }
                        for event in crate::remote::phone_files::take_events() {
                            state.handle_picker_event(event, cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    fn handle_picker_event(
        &mut self,
        event: crate::remote::phone_files::PickerEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            crate::remote::phone_files::PickerEvent::File { name, mime, bytes } => {
                self.start_file_upload(name, mime, bytes, cx)
            }
            crate::remote::phone_files::PickerEvent::Error(message) => {
                self.push_error(message);
                cx.notify();
            }
        }
    }

    fn fetch_remote_workspaces(&mut self, target: RemoteTarget, cx: &mut Context<Self>) {
        let generation = self.phone_client.generation;
        self.phone_client.list_in_flight = true;
        if self.workspaces.is_empty() {
            self.phone_client.status = "connecting to desktop".into();
        }
        cx.spawn(async move |this, cx| {
            loop {
                let request = target.clone();
                let result = cx
                    .background_spawn(async move { list_workspaces(&request) })
                    .await;
                let retry = this
                    .update(cx, |state, cx| {
                        if state.phone_client.generation != generation {
                            return false;
                        }
                        match result {
                            Ok(list) => {
                                state.apply_remote_workspaces(&target, list, cx);
                                false
                            }
                            Err(LinkError::RepairRequired) => {
                                // Retrying would only add failures to the
                                // desktop's rate limit; a new link fixes it.
                                state.phone_client.list_in_flight = false;
                                state.show_repair_required();
                                cx.notify();
                                false
                            }
                            Err(error) => {
                                state.phone_client.status = format!("desktop offline ({error})");
                                cx.notify();
                                true
                            }
                        }
                    })
                    .unwrap_or(false);
                if !retry {
                    break;
                }
                cx.background_executor().timer(LIST_RETRY).await;
            }
        })
        .detach();
    }

    pub(crate) fn pair_with_link(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(link) = PairLink::parse(text) else {
            self.push_error("That is not a GCode pairing link.".into());
            cx.notify();
            return;
        };
        self.phone_client.status = format!("pairing with {}", link.host);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let (target, list) = pair(&link, &device_name())?;
                    target.save()?;
                    Ok::<_, LinkError>((target, list))
                })
                .await;
            let _ = this.update(cx, |state, cx| match result {
                Ok((target, list)) => {
                    state.forget_remote_workspaces();
                    state
                        .errors
                        .retain(|e| e != NOT_PAIRED && e != REPAIR_REQUIRED);
                    state.phone_client.target = Some(target.clone());
                    state.apply_remote_workspaces(&target, list, cx);
                }
                Err(error) => {
                    state.phone_client.status = "pairing failed".into();
                    state.push_error(format!("Pairing failed: {error}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The desktop knows this phone's token but has no certificate pin for
    /// it (paired before pinning): stop reconnecting and ask for a new link.
    fn show_repair_required(&mut self) {
        self.phone_client.repair_required = true;
        self.phone_client.status = "pair again".into();
        if !self.errors.iter().any(|e| e == REPAIR_REQUIRED) {
            self.push_error(REPAIR_REQUIRED.into());
        }
    }

    pub(crate) fn forget_desktop(&mut self, cx: &mut Context<Self>) {
        RemoteTarget::forget();
        self.forget_remote_workspaces();
        self.errors.retain(|e| e != REPAIR_REQUIRED);
        self.phone_client.target = None;
        self.phone_client.status = "not paired".into();
        cx.notify();
    }

    fn forget_remote_workspaces(&mut self) {
        self.phone_client.generation += 1;
        self.phone_client.list_in_flight = false;
        self.phone_client.next_refresh = None;
        self.phone_client.repair_required = false;
        self.phone_client.warmed.clear();
        let keys: Vec<String> = self.workspaces.iter().map(|w| w.key.clone()).collect();
        for key in &keys {
            self.unload_workspace(key);
        }
        self.workspaces.clear();
        self.active_workspace = None;
        self.active = None;
        self.conversations.clear();
    }

    /// A remote workspace's desktop link dropped. It never runs out of
    /// candidates: retry with backoff while the app is open, unless this
    /// connection was refused with `repair_required`.
    pub(crate) fn handle_remote_exit(
        &mut self,
        ws_key: &str,
        exit: Option<crate::backend::conn::BackendExit>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(ws) = self.ws(ws_key) else {
            return false;
        };
        let was_started = ws.started;
        let attempts = ws.restart_attempts;
        self.reset_connection_state(ws_key);
        if exit.is_some_and(|exit| exit.repair_required) {
            if let Some(ws) = self.ws_mut(ws_key) {
                ws.kill = None;
                ws.status = "pair again".into();
            }
            self.show_repair_required();
            cx.notify();
            return true;
        }
        let delay_ms = (1000u64 << attempts.min(4)).min(MAX_RECONNECT_DELAY_MS);
        let generation = match self.ws_mut(ws_key) {
            Some(ws) => {
                ws.kill = None;
                ws.restart_attempts = attempts.saturating_add(1);
                ws.status = if was_started {
                    "reconnecting to desktop".into()
                } else {
                    "desktop offline".into()
                };
                ws.generation
            }
            None => return false,
        };
        let key = ws_key.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = this.update(cx, |state, cx| {
                if state
                    .ws(&key)
                    .is_some_and(|w| w.generation == generation && !w.pumping)
                {
                    state.spawn_workspace(&key, cx);
                }
            });
        })
        .detach();
        cx.notify();
        true
    }
}
