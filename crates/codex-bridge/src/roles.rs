use crate::ChatMode;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Error, Result};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    model: String,
    #[serde(default)]
    input_modalities: Vec<String>,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    is_default: bool,
    default_reasoning_effort: Option<String>,
    supported_reasoning_efforts: Vec<Effort>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Effort {
    reasoning_effort: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    data: Vec<Model>,
    next_cursor: Option<String>,
}

/// Visible app-server models, in the order returned across model/list pages.
pub struct CatalogModel {
    pub input_modalities: Vec<String>,
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
}

#[derive(Default)]
pub struct Catalog {
    models: Vec<CatalogModel>,
}

impl Catalog {
    pub fn append(&mut self, page: &Value) -> Result<Option<String>> {
        let page: Page = serde_json::from_value(page.clone())?;
        for item in page.data {
            if item.hidden
                || item.model.trim().is_empty()
                || self.models.iter().any(|entry| entry.id == item.model)
            {
                continue;
            }
            let mut efforts = Vec::new();
            for option in item.supported_reasoning_efforts {
                let effort = option.reasoning_effort;
                if !effort.trim().is_empty() && !efforts.contains(&effort) {
                    efforts.push(effort);
                }
            }
            let default_effort = item
                .default_reasoning_effort
                .filter(|value| efforts.contains(value))
                .or_else(|| efforts.first().cloned());
            self.models.push(CatalogModel {
                input_modalities: item.input_modalities,
                name: if item.display_name.trim().is_empty() {
                    item.model.clone()
                } else {
                    item.display_name
                },
                id: item.model,
                is_default: item.is_default,
                efforts,
                default_effort,
            });
        }
        Ok(page.next_cursor)
    }

    pub fn models(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.models
            .iter()
            .map(|entry| (entry.id.as_str(), entry.efforts.as_slice()))
    }

    pub fn entries(&self) -> &[CatalogModel] {
        &self.models
    }
}

#[test]
fn catalog_retains_visible_server_defaults_and_wire_ids_only() {
    let mut catalog = Catalog::default();
    catalog
        .append(&json!({"data":[
            {"model":"hidden","hidden":true,"supportedReasoningEfforts":[]},
            {"model":"z","supportedReasoningEfforts":[]},
            {"id":"alias","model":"a","displayName":"Visible","isDefault":true,
             "defaultReasoningEffort":"high","supportedReasoningEfforts":[
                {"reasoningEffort":"low"},{"reasoningEffort":"high"}
             ]}
        ]}))
        .unwrap();
    catalog
        .append(&json!({"data":[
            {"model":"a","supportedReasoningEfforts":[]},
            {"model":"b","defaultReasoningEffort":"absent","supportedReasoningEfforts":[
                {"reasoningEffort":"medium"},{"reasoningEffort":"medium"}
            ]}
        ]}))
        .unwrap();
    assert_eq!(
        catalog.models().map(|m| m.0).collect::<Vec<_>>(),
        ["z", "a", "b"]
    );
    let entries = catalog.entries();
    assert_eq!(entries[0].name, "z");
    assert!(entries[0].default_effort.is_none());
    assert_eq!(entries[1].name, "Visible");
    assert!(entries[1].is_default);
    assert_eq!(entries[1].default_effort.as_deref(), Some("high"));
    assert_eq!(entries[2].efforts, ["medium"]);
    assert_eq!(entries[2].default_effort.as_deref(), Some("medium"));
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Worker,
    Explorer,
    VisualJudge,
}

#[derive(Clone)]
pub struct Delegation {
    role: Role,
    model: String,
    effort: String,
}

/// Created by the orchestrator using the actual parent, never model-provided ancestry.
pub struct Child {
    profile: Delegation,
    read_only: bool,
}

/// Immutable while registered. A thread ID alone never conveys authority.
pub struct StartedChild {
    pub id: String,
    pub parent_id: Option<String>,
    pub workspace: PathBuf,
    pub model: String,
    pub effort: String,
    pub sandbox: String,
    pub approval_policy: String,
    pub(crate) child: Child,
}

impl Delegation {
    pub fn new(role: Role, model: &str, effort: &str) -> Self {
        Self {
            role,
            model: model.into(),
            effort: effort.into(),
        }
    }

    pub fn child(
        &self,
        catalog: &Catalog,
        parent: Option<&Child>,
        restricted: bool,
    ) -> Result<Child> {
        if let Some(parent) = parent
            && (parent.profile.role != Role::Worker || self.role == Role::Worker)
        {
            return Err(Error::other(
                "Only a worker can delegate to a read-only leaf",
            ));
        }
        if !catalog
            .models
            .iter()
            .any(|model| model.id == self.model && model.efforts.contains(&self.effort))
        {
            return Err(Error::other("Model or effort unavailable for this account"));
        }
        Ok(Child {
            profile: self.clone(),
            read_only: restricted
                || self.role != Role::Worker
                || parent.is_some_and(|p| p.read_only),
        })
    }
}

impl Child {
    fn mode(&self) -> ChatMode {
        if self.read_only {
            ChatMode::Regular
        } else {
            ChatMode::Ask
        }
    }

    /// Outer filesystem policy. Tool availability must also be checked by the host.
    pub fn start_params(&self, workspace: &str) -> Value {
        let mut params = json!({
            "cwd": workspace,
            "ephemeral": true,
            "dynamicTools": [],
            "model": self.profile.model,
            "allowProviderModelFallback": false,
            "config": {
                "model_reasoning_effort": self.profile.effort,
                "agents":{"enabled":false},
                "features":{"multi_agent_v2":false, "request_permissions_tool":false}
            }
        });
        self.mode().configure(&mut params, workspace);
        params
    }

    pub(crate) fn verify(
        self,
        reply: &Value,
        workspace: PathBuf,
        parent_id: Option<String>,
    ) -> Result<StartedChild> {
        self.verify_persistence(reply, workspace, parent_id, true)
    }

    pub(crate) fn verify_persistence(
        self,
        reply: &Value,
        workspace: PathBuf,
        parent_id: Option<String>,
        ephemeral: bool,
    ) -> Result<StartedChild> {
        let thread = &reply["thread"];
        let id = thread["id"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| Error::other("Missing thread ID"))?;
        if thread["ephemeral"] != ephemeral
            || reply["cwd"].as_str().map(Path::new) != Some(workspace.as_path())
        {
            return Err(Error::other("Unexpected thread persistence or workspace"));
        }
        let model = reply["model"].as_str().unwrap_or_default();
        let effort = reply["reasoningEffort"].as_str().unwrap_or_default();
        if model.is_empty()
            || effort.is_empty()
            || model != self.profile.model
            || effort != self.profile.effort
        {
            return Err(Error::other("Unexpected child model or effort"));
        }
        let cwd = workspace
            .to_str()
            .ok_or_else(|| Error::other("Invalid workspace path"))?;
        if !self.mode().accepts(reply, cwd) {
            return Err(Error::other("Unexpected child permissions"));
        }
        Ok(StartedChild {
            id: id.into(),
            parent_id,
            workspace,
            model: model.into(),
            effort: effort.into(),
            sandbox: reply["sandbox"]["type"].as_str().unwrap_or_default().into(),
            approval_policy: reply["approvalPolicy"].as_str().unwrap_or_default().into(),
            child: self,
        })
    }
}

#[test]
fn mismatched_thread_start_is_never_admitted() {
    let reply = json!({
        "thread": {"id":"leaf", "ephemeral":true},
        "cwd":"workspace", "model":"light", "reasoningEffort":"low",
        "sandbox":{"type":"readOnly", "networkAccess":false},
        "approvalPolicy":"never","approvalsReviewer":"user"
    });
    let verify = |response: &Value| {
        Child {
            profile: Delegation::new(Role::VisualJudge, "light", "low"),
            read_only: true,
        }
        .verify(response, "workspace".into(), Some("worker".into()))
    };
    assert!(verify(&reply).is_ok());
    for (field, invalid) in [
        ("/thread/id", json!("")),
        ("/thread/ephemeral", json!(false)),
        ("/cwd", json!("other")),
        ("/model", json!("fallback")),
        ("/reasoningEffort", json!(null)),
        ("/sandbox/type", json!("workspaceWrite")),
        ("/sandbox/networkAccess", json!(true)),
        ("/approvalPolicy", json!("on-request")),
    ] {
        let mut changed = reply.clone();
        *changed.pointer_mut(field).unwrap() = invalid;
        assert!(verify(&changed).is_err(), "{field}");
    }
}
