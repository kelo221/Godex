//! The desktop window owns the Antigravity catalog. Only a user action can
//! choose an external agent or opt a Codex conversation into delegation.
use crate::{
    app::{native_chat::worker, store::AppState},
    shared::i18n::label,
};
use godex_codex_bridge::agy::{self, Snapshot};
use gpui::Context;
use std::io;
use tokio::sync::oneshot;

type Catalog = std::sync::Arc<tokio::sync::OnceCell<Vec<(String, String)>>>;
#[derive(Default)]
pub(crate) struct Agy {
    pub models: Vec<(String, String)>,
    pub selected: Option<String>,
    pub quota: Vec<agy::Quota>,
    pub busy: bool,
    pub error: Option<String>,
    pub delegate: bool,
    draft: bool,
    discovery: Catalog,
}

impl Agy {
    // 冷启动并发查询共享同一个结果，不写入选择器，也不自动开启委派。
    pub(crate) fn list_catalog(&self) -> Catalog {
        if self.models.is_empty() {
            self.discovery.clone()
        } else {
            std::sync::Arc::new(tokio::sync::OnceCell::new_with(Some(self.models.clone())))
        }
    }
    pub(crate) fn select(&mut self, id: &str) -> bool {
        if self.busy || !self.models.iter().any(|(m, _)| m == id) {
            return false;
        }
        self.error = None;
        if self.selected.as_deref() != Some(id) {
            self.delegate = false;
            self.selected = Some(id.into());
        }
        true
    }

    pub(crate) fn set_delegate(&mut self, enabled: bool) {
        self.delegate = enabled && self.model().is_some();
    }

    pub(crate) fn model(&self) -> Option<&str> {
        self.selected
            .as_deref()
            .filter(|id| !self.busy && self.models.iter().any(|(m, _)| m == id))
    }

    fn apply(&mut self, result: io::Result<Snapshot>) {
        self.busy = false;
        self.discovery = Default::default();
        self.error = None;
        match result {
            Ok(snapshot) => {
                let first = self.models.is_empty() && self.selected.is_none() && !self.draft;
                self.models = snapshot.models;
                self.quota = snapshot.quota;
                if first {
                    self.selected = self.models.first().map(|(id, _)| id.clone());
                } else if self.model().is_none() {
                    self.delegate = false;
                    self.selected = None;
                    self.error = Some(
                        label(
                            "The selected model is unavailable. Choose another Antigravity model.",
                            "所选模型不可用，请选择其他 Antigravity 模型。",
                        )
                        .into(),
                    );
                }
            }
            Err(error) => {
                self.models.clear();
                self.quota.clear();
                self.delegate = false;
                self.error = Some(
                    if error.kind() == io::ErrorKind::NotFound {
                        label(
                            "Install the Antigravity CLI (agy), then refresh.",
                            "请安装 Antigravity CLI (agy)，然后刷新。",
                        )
                    } else {
                        label(
                            "Could not read Antigravity models. Check agy login and refresh.",
                            "无法读取 Antigravity 模型。请检查 agy login 并刷新。",
                        )
                    }
                    .into(),
                );
            }
        }
    }
}

impl AppState {
    pub(crate) fn uses_agy(&self) -> bool {
        self.active
            .as_deref()
            .map_or(self.native.agy.draft, super::super::native_chat::is_agy)
    }

    pub(crate) fn choose_agy(&mut self, model: &str) -> bool {
        if !self.native_chat()
            || (self.active.is_some() && !self.uses_agy())
            || !self.native.agy.select(model)
        {
            return false;
        }
        self.native.agy.draft = true;
        true
    }
    pub(crate) fn choose_codex(&mut self, model: &str) -> bool {
        if !self.native_chat()
            || (self.active.is_some() && self.uses_agy())
            || !self.native.select_model(model)
        {
            return false;
        }
        self.native.agy.draft = false;
        true
    }

    pub(crate) fn refresh_agy(&mut self, cx: &mut Context<Self>) {
        if self.native.agy.busy || !self.native.enabled || self.phone_client.enabled {
            return;
        }
        self.native.agy.busy = true;
        self.native.agy.error = None;
        cx.notify();
        let (tx, rx) = oneshot::channel();
        if let Err(e) = worker(async move {
            let _ = tx.send(agy::discover().await);
        }) {
            self.native.agy.apply(Err(e));
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = rx
                .await
                .unwrap_or_else(|_| Err(io::Error::other("Antigravity worker exited")));
            let _ = this.update(cx, |s, cx| {
                s.native.agy.apply(result);
                cx.notify();
            });
        })
        .detach();
    }
}

#[test]
fn refresh_never_opts_in_or_substitutes_a_missing_model() {
    let mut agy = Agy::default();
    let snapshot = |id: &str| {
        Ok(Snapshot {
            models: vec![(id.into(), id.into())],
            quota: vec![],
        })
    };
    agy.apply(snapshot("one"));
    assert_eq!(agy.model(), Some("one"));
    assert!(!agy.delegate);
    agy.set_delegate(true);
    agy.apply(snapshot("one"));
    assert!(agy.delegate);
    agy.apply(snapshot("two"));
    assert!(!agy.delegate);
    assert!(agy.model().is_none());
    assert!(!agy.select("one"));
    assert!(agy.select("two"));
    agy.apply(Err(io::Error::from(io::ErrorKind::NotFound)));
    assert!(agy.model().is_none());
    assert!(agy.error.is_some());
    assert!(agy.models.is_empty());
}

#[test]
fn list_models_reuses_window_catalog_without_selecting_or_delegating() {
    let mut owner = Agy::default();
    let cold = owner.list_catalog();
    cold.set(vec![("one".into(), "One".into())]).unwrap();
    assert_eq!(owner.list_catalog().get().unwrap()[0].0, "one");
    assert!(owner.selected.is_none() && !owner.delegate && owner.models.is_empty());
    owner.apply(Ok(Snapshot {
        models: vec![("two".into(), "Two".into())],
        quota: vec![],
    }));
    assert_eq!(owner.list_catalog().get().unwrap()[0].0, "two");
    owner.apply(Err(io::Error::other("offline")));
    assert!(owner.list_catalog().get().is_none());
}
