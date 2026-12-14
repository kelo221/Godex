use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Error, Result};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    model: String,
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

#[derive(Default)]
pub struct Catalog {
    models: BTreeMap<String, Vec<String>>,
}

impl Catalog {
    pub fn append(&mut self, page: &Value) -> Result<Option<String>> {
        let page: Page = serde_json::from_value(page.clone())?;
        for item in page.data {
            self.models.insert(
                item.model,
                item.supported_reasoning_efforts
                    .into_iter()
                    .map(|e| e.reasoning_effort)
                    .collect(),
            );
        }
        Ok(page.next_cursor)
    }

    pub fn models(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.models
            .iter()
            .map(|(model, efforts)| (model.as_str(), efforts.as_slice()))
    }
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
            .get(&self.model)
            .is_some_and(|options| options.contains(&self.effort))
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
    /// Outer filesystem policy. Tool availability must also be checked by the host.
    pub fn start_params(&self, workspace: &str) -> Value {
        json!({
            "cwd": workspace,
            "ephemeral": true,
            "dynamicTools": [],
            "model": self.profile.model,
            "allowProviderModelFallback": false,
            "sandbox": if self.read_only {"read-only"} else {"workspace-write"},
            "approvalPolicy": if self.read_only {"never"} else {"on-request"},
            "config": {
                "model_reasoning_effort": self.profile.effort,
                "agents":{"enabled":false},
                "features":{"multi_agent_v2":false, "request_permissions_tool":false}
            }
        })
    }

    pub(crate) fn verify(
        self,
        reply: &Value,
        workspace: PathBuf,
        parent_id: Option<String>,
    ) -> Result<StartedChild> {
        let thread = &reply["thread"];
        let id = thread["id"]
            .as_str()
            .filter(|id| !id.trim().is_empty())
            .ok_or_else(|| Error::other("Missing thread ID"))?;
        if thread["ephemeral"] != true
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
        let (sandbox, approval) = if self.read_only {
            ("readOnly", "never")
        } else {
            ("workspaceWrite", "on-request")
        };
        if reply["sandbox"]["type"] != sandbox
            || reply["sandbox"]["networkAccess"] != false
            || reply["approvalPolicy"] != approval
        {
            return Err(Error::other("Unexpected child permissions"));
        }
        Ok(StartedChild {
            id: id.into(),
            parent_id,
            workspace,
            model: model.into(),
            effort: effort.into(),
            sandbox: sandbox.into(),
            approval_policy: approval.into(),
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
        "approvalPolicy":"never"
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
