# Native Godex workflow tools

## Contract

Native Codex chat provides read-only `ListSavedWorkflows` and `GetSavedWorkflow` tools. Both use the current session's workspace and the existing `workflows/list` RPC owner. Definitions are never read from disk by this tool, and it cannot create, start, cancel, or mutate workflow runs.

## Ownership and scope

- `AppState` owns cached definitions in each `WorkspaceHandle.saved_workflows` query.
- Calls are admitted only when the native session's workspace path equals `DesktopCall.workspace`.
- Each call requests a refresh through `fetch_saved_workflows_for` and awaits the existing request's query state and replies to the oneshot when that owner settles it. A bounded 30-second wait returns a retryable pending message if the runtime has not settled the request.
- Responses expose workflow scope, name, description, intended use, and typed arguments. They omit filesystem paths and invalid-file diagnostics.
- History queries share the workflow history owner. Only the UI requires a selected form.

## Acceptance scenarios

1. Listing loads project and global definitions through the existing workspace RPC when needed, without requiring the Workflows pane to have been opened.
2. Listing can be scoped to project or global. Invalid scopes and extra arguments are rejected.
3. Detail lookup returns one named workflow only from the requested scope.
4. A session from another workspace or a mismatched DesktopCall workspace receives no data.
5. Missing, rejected, or slow workflow RPC responses return a bounded error. No filesystem paths are returned.
6. These tools never create sessions, start/cancel runs, mutate definitions, or invoke shell/process execution.

## Run history

ListWorkflowRuns and GetWorkflowRun share the existing workspace history cache and the workflows/runs RPC. The right-panel selection is independent of tool calls. Require an exact definition and scope, and return metadata for up to 50 runs without revealing script inputs or artifact contents. Reject unknown run IDs and preserve the current chat, workflow form and drafts. Verify an empty history via a real saved fixture and a scoped record via regression tests.
