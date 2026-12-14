use super::*;

impl ChatMode {
    fn approvals(self) -> (&'static str, &'static str) {
        match self {
            Self::Ask => ("on-request", "user"),
            Self::AutoReview => ("on-request", "auto_review"),
            Self::Plan | Self::Regular | Self::Workspace | Self::FullAccess => ("never", "user"),
        }
    }

    pub(crate) fn configure(self, params: &mut Value, cwd: &str) {
        let (policy, reviewer) = self.approvals();
        params["approvalPolicy"] = json!(policy);
        params["approvalsReviewer"] = json!(reviewer);
        params["config"]["features"]["guardian_approval"] = json!(self == Self::AutoReview);
        if self == Self::FullAccess {
            params["sandbox"] = json!("danger-full-access");
            return;
        }
        // 未指定 Windows 沙箱时，上游可能降级。只读线程和子线程也要显式指定受限令牌。
        #[cfg(windows)]
        {
            params["config"]["windows"] = json!({"sandbox":"unelevated"});
        }
        if matches!(self, Self::Regular | Self::Plan) {
            params["sandbox"] = json!("read-only");
            return;
        }
        params["sandbox"] = json!("workspace-write");
        params["runtimeWorkspaceRoots"] = json!([cwd]);
        params["config"]["sandbox_workspace_write"] = json!({
            "writable_roots": [], "network_access": false,
            "exclude_tmpdir_env_var": true, "exclude_slash_tmp": true
        });
    }

    pub(crate) fn accepts(self, reply: &Value, cwd: &str) -> bool {
        let (policy, reviewer) = self.approvals();
        let sandbox = &reply["sandbox"];
        if reply["approvalPolicy"] != policy || reply["approvalsReviewer"] != reviewer {
            return false;
        }
        if self != Self::FullAccess && sandbox["networkAccess"] != false {
            return false;
        }
        match self {
            Self::Regular | Self::Plan => sandbox["type"] == "readOnly",
            Self::FullAccess => sandbox["type"] == "dangerFullAccess",
            Self::Ask | Self::AutoReview | Self::Workspace => {
                sandbox["type"] == "workspaceWrite"
                    && sandbox["writableRoots"] == json!([])
                    && sandbox["excludeTmpdirEnvVar"] == true
                    && sandbox["excludeSlashTmp"] == true
                    && reply["runtimeWorkspaceRoots"] == json!([cwd])
            }
        }
    }

    pub(super) fn collaboration(self, model: &str, effort: Option<&str>) -> Value {
        // 上游用 null 载入原生模式指令。恢复线程时也要明确切回 default。
        json!({
            "mode": if self == Self::Plan { "plan" } else { "default" },
            "settings":{"model":model,"reasoning_effort":effort,"developer_instructions":null}
        })
    }
}
