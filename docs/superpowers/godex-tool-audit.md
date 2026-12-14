# Godex desktop tool comparison

Checked 14 December 2026 against the CLI built-in registry, the desktop bridge and live GPT-6-Luna Low chats in Plan and Ask modes. The CLI registry includes conditional tools. The Codex tool list varies with settings, mode, account and connected servers.

| Capability | Native desktop coverage |
| --- | --- |
| Speech and search | The main agent called `Speak`, `FindFiles` and `SearchCode` in two live runs. The tests required a random marker from a temporary source file and waited for the voice worker to finish. They do not measure speaker output. |
| Explorers and delegation | `godex_explorer` uses the selected provider. `agy_delegate` is separately configurable. The legacy coordinator, task output, stop, escalation and agent messaging APIs are absent from this session. |
| Files, shell and web | Native shell, patch, image viewing and web tools cover common operations. CLI tool names and argument formats differ. |
| Planning and tasks | Native Plan and user questions are available. The right panel can show plans and manual tasks. `TodoRead` and `TodoWrite` share the calling chat’s board. Updates merge by description and preserve manual overrides. `TodoVerify` stages the final review. The board confirms task identity and observed check numbers before saving completion. |
| Models and diagnostics | `ListModels` returns the current catalog. `AntigravityUsage` queries agy. `Diagnostics` validates JSON and JS/TS syntax when enabled. Project language servers require Full access and a supported installation. |
| Sessions and projects | `ListSessions` and `ReadSession` inspect account-visible Codex chats in the same workspace. Reads return up to 100 recent entries within 48 KB. `RenameSession` renames the current chat. Forking, cross-chat messages, pinning and archiving remain unavailable. |
| Reminders | `ReminderCreate`, `ReminderList`, `ReminderUpdate` and `ReminderDelete` manage one-shot transcript notices while Godex is running. They expire on exit or sign-out. Unattended Cron and OffPeak runs remain unavailable. |
| Workflows | `ListSavedWorkflows` and `GetSavedWorkflow` inspect saved definitions. `ListWorkflowRuns` and `GetWorkflowRun` inspect up to 50 recent runs per saved workflow. Execution and editing stay in the Workflows UI. |
| Plugins and runtime | Native plugin installation requests, MCP resources and JavaScript tool orchestration were available. Legacy plugin search, skill and topic readers, deferred calls, explicit compaction and CLI code mode have different interfaces or were absent. |

## Rechecking a release

Enable Voice and Code search before opening a fresh desktop Codex chat. Ask the agent to find a uniquely named source file with `FindFiles`, retrieve a value with `SearchCode` and speak a short completion message. Check the three tool results and listen for the message. Disable Voice and confirm the same chat cannot speak again. The automated live test is documented in [the preview test guide](godex-preview-test.md).
