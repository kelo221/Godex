# Native Codex session tools

## Contract

`ListSessions` lists
account-visible Codex sessions whose canonical workspace path matches the
current call workspace. `ReadSession` returns visible user, assistant, and
supported desktop-tool transcript entries for one such session. `RenameSession`
persists a title for the current native Codex session through the upstream
`thread/name/set` request. The Codex bridge remains the owner of account
authentication and session visibility. The active native session supplies the
workspace scope, and the bridge verifies the requested thread ID and cwd before
reading or renaming it.

Pin and archive are not exposed because the GPUI bridge has no authoritative
mutation methods for them.

## Event order

```text
DesktopCall → validate session/workspace scope → background bridge request
            → verify requested thread/cwd → read or persist title
            → update current sidebar title after successful rename → reply
```

Calls are bound to the workspace attached to `DesktopCall`.
Historical tool definitions do not authorize a later call. Unsupported tool
names, Antigravity sessions, phone mode, missing active sessions, and workspace
mismatches fail closed.

## Acceptance scenarios

- List returns only top-level OpenAI app-server sessions in the exact current
  workspace, with IDs, title/preview, and update time.
- Read succeeds only for a listed thread in that exact workspace and returns
  user/assistant text and supported desktop tool call summaries.
- Unknown, cross-workspace, or malformed requests return a failed tool result
  without reading or changing another session.
- The calls do not execute commands, write files, or change active navigation.
- Rename persists via the Codex app-server and changes the sidebar title only
  after that request succeeds. Pin and archive are absent from the schemas.
