//! A new upstream variant needs an explicit desktop policy before updating this inventory.
use std::collections::BTreeSet;

#[test]
fn pinned_protocol_coverage() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../upstream/codex/codex-rs/app-server-protocol/src/protocol");
    let variants = |file: &str, marker: &str| {
        let source = std::fs::read_to_string(dir.join(file)).unwrap();
        source
            .split_once(marker)
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0
            .lines()
            .filter_map(|line| line.strip_prefix("    "))
            .filter(|s| s.starts_with(char::is_uppercase))
            .map(|s| s.split([' ', '(', '{', ',']).next().unwrap().to_owned())
            .collect::<BTreeSet<_>>()
    };
    let expected = |groups: &[&str]| {
        groups
            .iter()
            .flat_map(|g| g.split_whitespace())
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(
        variants("common.rs", "server_request_definitions! {"),
        expected(&[
            "CommandExecutionRequestApproval FileChangeRequestApproval ToolRequestUserInput McpServerElicitationRequest",
            "DynamicToolCall",
            // Disabled escalation, external auth and legacy transports fail closed.
            "PermissionsRequestApproval ChatgptAuthTokensRefresh AttestationGenerate ApplyPatchApproval ExecCommandApproval"
        ])
    );
    assert_eq!(
        variants("v2/item.rs", "pub enum ThreadItemPayload {"),
        expected(&[
            "UserMessage AgentMessage Plan CommandExecution FileChange DynamicToolCall CollabAgentToolCall SubAgentActivity",
            "McpToolCall WebSearch ImageView Sleep ImageGeneration ContextCompaction",
            // Internal payloads and private reasoning are hidden. Review mode is not exposed.
            "HookPrompt FunctionCallOutput Reasoning EnteredReviewMode ExitedReviewMode"
        ])
    );
}
