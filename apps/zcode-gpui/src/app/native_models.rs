//! One in-memory account and model selection for desktop chats and Settings.
use super::settings_godex::{Preview, Summary};
use godex_codex_bridge::{Catalog, CatalogModel, ExplorerProfile};
mod agy;

#[derive(Default)]
pub(crate) struct NativeModels {
    pub enabled: bool,
    pub(super) account: Preview,
    pub(crate) agy: agy::Agy,
}

/// Indices belong to this exact account snapshot. Refresh only carries over
/// validated IDs, never indices from a previous catalog.
pub(super) struct Selection {
    catalog: Catalog,
    model: usize,
    effort: Option<usize>,
}

impl Selection {
    pub(super) fn new(catalog: Catalog) -> Self {
        let model = catalog
            .entries()
            .iter()
            .position(|m| m.is_default)
            .unwrap_or_default();
        Self {
            catalog,
            model,
            effort: None,
        }
    }

    pub(super) fn count(&self) -> usize {
        self.catalog.entries().len()
    }

    pub(super) fn selected(&self) -> Option<(&str, Option<&str>)> {
        let model = self.catalog.entries().get(self.model)?;
        let effort = self
            .effort
            .and_then(|i| model.efforts.get(i))
            .or(model.default_effort.as_ref());
        Some((&model.id, effort.map(String::as_str)))
    }

    pub(super) fn restore(&mut self, model: &str, effort: Option<&str>) {
        if self.select_model(model)
            && let Some(effort) = effort
        {
            self.select_effort(effort);
        }
    }

    fn select_model(&mut self, id: &str) -> bool {
        let Some(index) = self.catalog.entries().iter().position(|m| m.id == id) else {
            return false;
        };
        if self.model != index {
            self.model = index;
            self.effort = None;
        }
        true
    }

    fn select_effort(&mut self, effort: &str) -> bool {
        let Some(model) = self.catalog.entries().get(self.model) else {
            return false;
        };
        let Some(index) = model.efforts.iter().position(|v| v == effort) else {
            return false;
        };
        self.effort = Some(index);
        true
    }
}

// 只保存可用目录快照。Explore 的唯一选择来自子智能体管理器，不能继承聊天模型。
pub(crate) struct ExplorerCatalog {
    codex: Vec<(String, Vec<String>)>,
    pub(crate) providers: Option<super::subagent_profiles::ModelSelectionView>,
}

impl ExplorerCatalog {
    pub(crate) async fn saved(
        &self,
    ) -> Option<(
        Option<ExplorerProfile>,
        std::collections::BTreeMap<String, godex_codex_bridge::NamedProfile>,
    )> {
        let root = crate::shared::data_paths::paths().data_root();
        let bytes = tokio::fs::read(root.join("v2/agents-state.json"))
            .await
            .ok()?;
        let state: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        let profile = self.resolve(&state);
        let mut named = std::collections::BTreeMap::new();
        // 仅信任用户管理器目录；项目文件不能注册同名配置或改变费用归属。
        if let Some(disabled) = state["disabledAgentIds"].as_array()
            && let Ok(mut dir) = tokio::fs::read_dir(root.join("agents")).await
        {
            let mut seen = std::collections::BTreeMap::new();
            while let Ok(Some(entry)) = dir.next_entry().await {
                let path = entry.path();
                if path.extension().is_none_or(|e| e != "md")
                    || !entry.file_type().await.is_ok_and(|t| t.is_file())
                    || !entry.metadata().await.is_ok_and(|m| m.len() <= 128 * 1024)
                {
                    continue;
                }
                let Ok(md) = tokio::fs::read_to_string(path).await else {
                    continue;
                };
                if let Some((name, p)) = self.user_profile(&md, disabled) {
                    if let Some(old) = seen.insert(name.to_lowercase(), name.clone()) {
                        named.remove(&old);
                    } else {
                        named.insert(name, p);
                    }
                }
            }
        }
        Some((profile, named))
    }

    pub(crate) fn user_profile(
        &self,
        md: &str,
        disabled: &[serde_json::Value],
    ) -> Option<(String, godex_codex_bridge::NamedProfile)> {
        let md = md.replace("\r\n", "\n");
        let (header, body) = md
            .trim_start_matches('\u{feff}')
            .strip_prefix("---\n")?
            .split_once("\n---\n")?;
        let docs = yaml_rust::YamlLoader::load_from_str(header).ok()?;
        let [doc] = docs.as_slice() else { return None };
        let name = doc["name"].as_str()?.trim();
        let prompt = body.trim();
        if name.is_empty()
            || name.len() > 128
            || name.chars().any(char::is_control)
            || prompt.is_empty()
            || disabled
                .iter()
                .any(|id| id == &format!("user:user:{}", name.to_lowercase()))
            || ["tools", "disallowedTools", "skills", "maxTurns"]
                .iter()
                .any(|k| !doc[*k].is_badvalue())
        {
            return None;
        }
        let (provider, model) = doc["model"].as_str()?.split_once('/')?;
        let effort = doc["thoughtLevel"].as_str()?;
        if !matches!(
            effort,
            "low" | "medium" | "high" | "xhigh" | "minimal" | "none"
        ) || model.is_empty()
            || !model
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c))
        {
            return None;
        }
        let selection=serde_json::from_value(serde_json::json!({"providerId":provider,"modelId":model,"options":{"reasoningLevel":effort}})).ok()?;
        let route = self.route(selection)?;
        Some((
            name.into(),
            godex_codex_bridge::NamedProfile {
                route,
                prompt: prompt.into(),
                description: doc["description"].as_str()?.trim().into(),
            },
        ))
    }

    pub(crate) fn resolve(&self, state: &serde_json::Value) -> Option<ExplorerProfile> {
        let selection: super::subagent_profiles::ModelSelection = serde_json::from_value(
            state
                .get("builtInModelSelectionOverrides")?
                .get("Explore")?
                .clone(),
        )
        .ok()?;
        self.route(selection)
    }

    fn route(
        &self,
        selection: super::subagent_profiles::ModelSelection,
    ) -> Option<ExplorerProfile> {
        let model = &selection.model_id;
        let effort = selection.reasoning_level()?;
        match selection.provider_id.as_str() {
            "antigravity" => {
                // 冷启动时聊天选择器的列表为空。由 ACP 在发送任务前核验可用模型、档位和只读模式。
                Some(ExplorerProfile::Antigravity(format!("{model}-{effort}")))
            }
            id if id == "codex"
                || self.providers.as_ref().is_some_and(|view| {
                    // 自定义 Codex 的 ID 由服务分配，须同时核对公开目录中的提供商、模型和档位。
                    view.validate_selection(&selection).is_ok()
                        && view.providers.iter().any(|p| {
                            p.provider_id == id
                                && p.provider_name.as_deref() == Some("Codex")
                                && p.api_type
                                    == Some(
                                        super::subagent_profiles::ProviderApiType::OpenaiResponses,
                                    )
                        })
                }) =>
            {
                self.codex
                    .iter()
                    .any(|(m, levels)| m == model && levels.iter().any(|l| l == effort))
                    .then(|| ExplorerProfile::Codex {
                        model: model.clone(),
                        effort: effort.into(),
                    })
            }
            _ => None,
        }
    }
}

impl NativeModels {
    pub(crate) fn explorer_catalog(&self) -> ExplorerCatalog {
        ExplorerCatalog {
            codex: self
                .models()
                .iter()
                .map(|m| (m.id.clone(), m.efforts.clone()))
                .collect(),
            providers: None,
        }
    }

    pub(crate) fn models(&self) -> &[CatalogModel] {
        match &self.account {
            Preview::Ready(Summary::SignedIn {
                models: Some(models),
                ..
            }) => models.catalog.entries(),
            _ => &[],
        }
    }

    pub(crate) fn selected(&self) -> Option<(&str, Option<&str>)> {
        self.account.selected()
    }

    pub(crate) fn select_model(&mut self, id: &str) -> bool {
        self.selection_mut().is_some_and(|s| s.select_model(id))
    }

    pub(crate) fn select_effort(&mut self, effort: &str) -> bool {
        self.selection_mut()
            .is_some_and(|s| s.select_effort(effort))
    }

    fn selection_mut(&mut self) -> Option<&mut Selection> {
        match &mut self.account {
            Preview::Ready(Summary::SignedIn { models, .. }) => models.as_mut(),
            _ => None,
        }
    }

    pub(crate) fn signed_out(&self) -> bool {
        matches!(self.account, Preview::Ready(Summary::SignedOut))
    }

    pub(crate) fn status(&self) -> String {
        self.account.status()
    }

    #[cfg(test)]
    pub(crate) fn test_signed_out(&mut self) {
        self.enabled = true;
        self.account = Preview::Ready(Summary::SignedOut);
    }

    #[cfg(test)]
    pub(crate) fn test_catalog(&mut self) {
        self.enabled = true;
        let mut catalog = Catalog::default();
        catalog.append(&serde_json::json!({"data":[
            {"model":"alpha", "displayName":"Alpha", "isDefault":true,
             "defaultReasoningEffort":"low",
             "supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}]},
            {"model":"beta", "displayName":"Beta", "defaultReasoningEffort":"medium",
             "supportedReasoningEfforts":[{"reasoningEffort":"high"},{"reasoningEffort":"medium"}]}
        ]})).unwrap();
        self.account = Preview::Ready(Summary::SignedIn {
            plan: "test".into(),
            models: Some(Selection::new(catalog)),
            limits: None,
        });
    }
}

#[test]
fn choices_are_scoped_to_the_current_account_and_model() {
    let mut native = NativeModels::default();
    assert!(native.selected().is_none());
    native.test_catalog();
    assert_eq!(native.selected(), Some(("alpha", Some("low"))));
    assert!(native.select_model("beta"));
    assert_eq!(native.selected(), Some(("beta", Some("medium"))));
    assert!(native.select_effort("high"));
    assert!(!native.select_model("unknown"));
    assert!(!native.select_effort("low"));
    assert_eq!(native.selected(), Some(("beta", Some("high"))));
    native.account = Preview::Ready(Summary::SignedOut);
    assert!(native.signed_out());
    assert!(native.models().is_empty());
    assert!(native.selected().is_none());
    assert!(!native.select_model("alpha"));
}

#[test]
fn refresh_uses_account_defaults_when_previous_model_or_effort_disappears() {
    let mut catalog = Catalog::default();
    catalog.append(&serde_json::json!({"data":[
        {"model":"plain","supportedReasoningEfforts":[]},
        {"model":"new","isDefault":true,"supportedReasoningEfforts":[{"reasoningEffort":"high"}]}
    ]})).unwrap();
    let mut models = Selection::new(catalog);
    models.restore("stale", Some("low"));
    assert_eq!(models.selected(), Some(("new", Some("high"))));
    models.restore("new", Some("low"));
    assert_eq!(models.selected(), Some(("new", Some("high"))));
    models.restore("plain", Some("high"));
    assert_eq!(models.selected(), Some(("plain", None)));
}
