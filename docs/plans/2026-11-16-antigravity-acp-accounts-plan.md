# Antigravity (agy ACP) accounts as GCode models — plan

Status: draft, revised 2026-11-20 for compliance. Decisions confirmed by the user:

- Backend: `agy acp` from Google's Antigravity CLI runs as an ACP agent, as in T3 Code (T3 installs
  `agy` from Google's CLI release channel, needs 1.5+, recommends 1.5.12+, and runs `agy acp`).
  GCode never makes direct calls to Google's model or quota APIs.
- Basis: a Google reply on the Antigravity developer forum (pasted by the user 2026-11-20) says
  ACP clients such as T3 Code may use a personal Antigravity plan for **single-user, interactive
  development** when they run the official `antigravity-acp` binary from the ACP Registry and
  sign in through its native OAuth flow (`auth.type: oauth-personal`). It names as enforced
  violations: extracting or proxying OAuth tokens, wrapping `agy -p` inside third-party agent
  loops, and automated multi-account rotation. The reply is not an official policy page; keep it
  with this plan. Its ban on agent loops is superseded by the updated terms below (2026-12-03).
- User decision 2026-11-20: **do what T3 does** (checked in pingdotgg/t3code): `agy acp`, every
  model agy lists for the account (T3's docs: "including Claude and GPT models when your plan has
  them"), and agy's own subagents shown as agy reports them.
- **Updated terms (antigravity.google/terms, read 2026-12-03)** replace the forum reply's
  "interactive-only" reading. Permitted: "running the unmodified Antigravity harness through its
  supported interfaces—such as wrapping it with a third-party user interface (e.g., via agent
  client protocol), calling it as a tool or subagent from another harness, using the Antigravity
  CLI in headless mode, or configuring it through supported customization and extension
  mechanisms (such as custom agents, MCP servers, skills, rules, hooks, plugins …)". Still banned:
  (a) using Antigravity entitlements or credentials (OAuth tokens) outside the official runtime;
  (b) modifying or bypassing the runtime, or "repurposing the Antigravity harness to act as a raw
  model proxy for an external agent loop or inference backend"; (c) sharing, pooling or reselling
  entitlements across users. User decision 2026-12-03: GCode subagents and workflow children may
  run on Antigravity models (e.g. Gemini 4 Neon as reviewer and visual judge). This stays on the
  allowed side because every GCode turn is one whole, unmodified agy turn: agy runs its own loop
  and tools, and GCode never feeds tool results back into agy as if it were a bare model.
- **Compliance with the Google Antigravity Additional Terms** (antigravity.google/terms, read
  2026-11-20). They name "using third party software, tools, or services to access the Service
  (e.g. using OpenClaw with Antigravity OAuth)" as a breach, which can lead to suspension of the
  Antigravity and Gemini CLI accounts. Therefore GCode:
  - never reads, copies, writes or swaps agy's Google login (the `gemini:antigravity` OS
    credential entry or any token file);
  - signs in and out only through agy's own ACP `authenticate` / `logout`;
  - has no quota probe (that would need the token) and no usage pill;
  - never switches accounts automatically. The user picks the account in use. To use another
    Google account, the user signs out and signs in again through agy.
- The user's accounts are separate paid plans, used one at a time.

Superseded (2026-11-16 draft): automatic rotation on quota, the `cloudcode-pa` usage probe, and
the t3code per-account token storage (`AGY_ACP_FORCE_FILE_STORAGE`, absent in agy 1.5.9 anyway).

Reference: pingdotgg/t3code `apps/server/src/provider/antigravityAuthSupport.ts`,
`AntigravityProvider.ts`, `acp/AntigravityAcpSupport.ts`, `mcp/AcpMcpStdioBridge.ts`. Check the
license before copying code; otherwise reimplement from behavior.

## 0. Verified agy constraints (agy 1.5.9, Windows, 2026-11-16)

- `--gemini-dir <dir> --app-data-dir antigravity-acp` isolates all agy files (conversations, logs,
  config) in `<dir>`; the user's real `~/.gemini` is untouched. Startup is ~0.1 s (native binary).
- **Google sign-in is shared.** agy keeps the OAuth token in one OS credential entry
  (`gemini:antigravity` in Windows Credential Manager); every profile without another auth method
  uses it. GCode leaves this entry alone (see the compliance rules above).
- `<dir>/antigravity-acp/settings.json` with `{"auth":{"type":"gemini-api-key"}}` plus
  `GEMINI_API_KEY` makes agy authenticate with the key and ignore the shared login (log:
  `ChainedAuth: authenticated via gemini_api_key`).
- Therefore at most one Google-login account (`oauth-personal` or `oauth-business`) is configured
  in GCode; other accounts use `gemini-api-key` or `agent-platform`.
- `session/new` reports `models.availableModels` (effort baked into ids, e.g.
  `gemini-4-argon-high`, `claude-opus-5-5-low`) and `configOptions` `model`, `thought_level`,
  `mode` (`default`, `accept-edits`, `plan`); `_meta.antigravity.tier` names the plan.
- agy prints the Google sign-in link on stdout and opens the browser itself. GCode shows the link
  for the phone and does not override `BROWSER`.

Registry binary `antigravity-acp` 1.5.0 (Windows x64, checked 2026-11-20, **not used**: T3 runs
`agy acp`, so the CLI is what Google's reply approved; kept here for reference):

- Zip from `dl.google.com/agy-extensions/releases/...`, sha256 matches the registry entry; it
  holds `agy_acp_server.exe` (58 MB, Python app) and `localharness_external.exe` (156 MB).
- No `--gemini-dir`, `--app-data-dir`, `--sandbox` or telemetry flags (only debug / logging
  flags). It reads `GEMINI_HOME` (default `~/.gemini`) and its settings from
  `$GEMINI_HOME/antigravity-acp/settings.json`, the same layout as GCode's account profiles.
- Auth only via `auth.type` in settings.json or ACP `authenticate` (env alone no longer selects a
  method); `GEMINI_API_KEY` is the key for `gemini-api-key`, `GOOGLE_API_KEY` or ADC for
  `agent-platform`. Auth methods: `oauth-personal`, `oauth-business`, `gemini-api-key`,
  `agent-platform`. Capabilities: `loadSession`, image prompts, HTTP/SSE MCP, `logout`.
- With `auth.type: oauth-personal` and no stored login, `session/new` itself opens the Google
  sign-in in the browser. Assume `agy acp` may do the same: GCode never opens sessions for a
  Google account it does not know as signed in.

## 1. Product rules

1. An **Antigravity account** has an auth method: Google account (`oauth-personal`), Gemini
   Enterprise (`oauth-business` + GCP project/location), Gemini API key, or Agent Platform. Only
   one account may use the Google login (§0).
2. **One account is in use** (`activeAccountId`): the one the user picked with **Use** in
   Settings, or the first account. Every Antigravity session runs on it.
   GCode never changes it on its own; a quota error ends the turn with agy's message.
3. Changing the account in use affects new agy sessions. A thread already bound to another account
   keeps that binding until the next turn, which then starts a new agy session on the account in
   use. agy's context does not carry across, so GCode seeds the new session with a handoff prompt
   built from GCode's transcript (compaction summary + recent turns) and shows a
   "Switched to account X" divider.
4. The model picker shows one **Antigravity** group. Models come from agy's `model` config option
   (with `thought_level` values) reported for the account in use; every listed model is offered,
   as in T3.
5. Antigravity models may run anywhere a conversation model runs: the main thread, forks, side
   chats, subagents, workflow children and nested workflow children (updated terms, 2026-12-03).
   Settings › Subagents offers them, and `model: antigravity/<id>` frontmatter or a plugin-agent
   override selects them. (2026-11-20 to 2026-12-03 they were refused outside user-driven
   conversations; that gate is removed.)
6. Antigravity models are **agent-backed**: agy runs its own loop and tools; GCode renders the
   streamed result, routes permission prompts and offers GCode's tools over MCP. They are not
   offered for auxiliary slots (title, compaction summary, WebFetch extraction, ReadSessionContext)
   in v1; those keep their current models.
7. Read-only sessions: every ACP permission request other than read / search / think / fetch is
   rejected automatically, and agy is launched with `--sandbox`. A session is read-only in plan
   mode, and also when its tool allowlist (a subagent's `tools:`) has no file-writing tool (Edit,
   Write, MultiEdit, NotebookEdit), because agy uses its own tools and would otherwise ignore the
   allowlist. So a read-only reviewer on agy cannot run shell commands either. GCode never
   auto-approves on agy's behalf beyond the thread's permission mode. Every read-only turn starts
   with a short note telling agy this, so it uses its read / search tools and does not try shell
   commands (2026-12-06: a reviewer's denied `rg` ended its turn with no reply).
   If agy ends a turn (any stop reason other than `cancelled`) without any reply text, the turn
   fails with a clear error naming the actions GCode denied in it, rather than completing
   empty. A subagent then reports a failure, not an empty result. There is no automatic retry
   (rule 8).
8. Errors from agy (quota, auth, server) are shown as they are. No silent retries, no automatic
   "continue" (see "no workarounds for provider bugs").
9. **Quota is read only through `agy usage --json`** (official subcommand, agy 1.5.22+, added
   2026-12-05), never by reading agy's token. Agents read it with the deferred `AntigravityUsage`
   tool, and the Agent tool checks it before it starts a subagent whose model is `antigravity/*`.
   If any bucket of that model's group is at 0%, the call fails at once and says when the bucket
   resets. Under 10% the call runs, and the result carries a note. GCode still never switches the
   model or the account because of quota. Details: `apps/zcode-cli/docs/design/v2/tool/22-antigravity-usage.md`.

## 2. Ownership

| State                                            | Owner                                                    | Notes                                                  |
| ------------------------------------------------ | -------------------------------------------------------- | ------------------------------------------------------ |
| Account list, auth method, GCP fields, in use    | `AntigravityAccountService` (bootstrap), `accounts.json` | API keys in the shared OS credential store, write-only |
| Google login (OAuth token)                       | agy itself (shared OS credential entry)                  | GCode never reads or writes it                         |
| agy processes, ACP sessions                      | `AntigravityAgentHost` (adapters `src/acp/`)             | one process per account + sandbox, 5 min idle release  |
| GCode session ↔ (account, agy sessionId) binding | `AntigravityAgentHost`, `sessions.json`                  | used for `session/load` on resume                      |
| Model list of the account in use                 | `AntigravityRuntime` (bootstrap), `catalog.json`         | published to the Provider Registry as external source  |
| Transcript                                       | GCode session store                                      | built from ACP `session/update` events                 |

Profile layout (per account):

```
~/.zcode/v2/antigravity/accounts.json                               account list, activeAccountId
~/.zcode/v2/antigravity/catalog.json                                models + thought levels of the account in use
~/.zcode/v2/antigravity/sessions.json                               GCode sessionId → {accountId, agy sessionId, last reply}
~/.zcode/v2/antigravity/profiles/<hash(accountId)>/                 --gemini-dir, GEMINI_HOME
~/.zcode/v2/antigravity/profiles/<hash>/antigravity-acp/            --app-data-dir, settings.json
```

Launch: `agy acp --gemini-dir <profile> --app-data-dir antigravity-acp --disable-telemetry
[--sandbox]` with a clean environment: inherited Google credential variables removed, then
`GEMINI_HOME`, plus `GEMINI_API_KEY` / `GOOGLE_API_KEY` only for key-based methods.

## 3. Event order

```mermaid
sequenceDiagram
  participant G as GPUI
  participant R as CLI runtime (turn loop)
  participant M as Antigravity model executor
  participant S as AntigravityAccountService
  participant H as AntigravityAgentHost
  participant A as agy acp (account in use)
  participant P as permissionBroker
  G->>S: setActiveAccount (user only)
  G->>R: send message (model antigravity/x)
  R->>M: streamText (invocation context: agentSession {sessionId, cwd, readOnly, requestPermission})
  M->>H: streamTurn (serialized per GCode session)
  H->>S: activeLaunch (account in use, or a clear error)
  H->>A: spawn if cold, initialize, session/load (binding) or session/new {cwd}
  H->>A: session/set_config_option model / thought_level (only when changed)
  H->>A: session/prompt (new user text, or handoff transcript on a fresh agy session)
  A-->>H: session/update (text, thought, tool_call, tool_call_update)
  H-->>R: model events (text, reasoning, provider-executed tool call + result)
  R-->>G: transcript events (tool cards render live)
  A->>H: session/request_permission
  H->>P: request (mode rules below) → PermissionRequested / PermissionResolved
  P-->>G: permission prompt
  A-->>H: prompt result {stopReason} or error (shown as is)
  H->>H: no reply text and not cancelled → fail the turn (names denied actions)
  H->>H: store binding {accountId, agy sessionId, last reply} in sessions.json
  R->>R: no client tool calls → turn ends
```

Cancel: GCode stop aborts the stream → ACP `session/cancel`; the turn ends when agy returns
`stopReason: cancelled` (→ `ModelRequestCancelled`). No timeout-based completion.

## 4. Architecture seam

An Antigravity model is an ordinary `Model` built with `createModel({ executor })`
(`adapters/src/acp/antigravity-model-executor.ts`). One `streamText` call is one whole agy turn:
agy's own tool calls come out as provider-executed `tool_call` + `provider_tool_result` events,
which core already renders live as tool cards (`provider-tool-rounds`). The turn loop ends the
turn because no client tool calls remain, so no separate turn driver is needed.

The executor needs more than messages, so core passes `agentSession` in the
`ModelInvocationContext` (`contracts/src/model/invocation-context.ts`, set in
`core/src/runtime/methods/model.ts` via `helpers/agent-session-context.ts`): GCode sessionId,
working directory, `readOnly` (§1 rule 7) and `requestPermission`. Subagent and workflow
child runtimes build the same context, so they run agy like the main thread (§1 rule 5); their
permission broker already routes prompts to the parent session. Without the context (titles,
compaction summaries, web search helpers) the executor fails with a clear message instead of
misbehaving; `generateText` always fails.

Prompting (`adapters/src/acp/agent-turn.ts`): when the bound agy session's last reply matches the
last assistant text GCode holds, only the new user message is sent; otherwise (first turn, other
account, edited history, compaction) a fresh agy session gets a handoff transcript (max 60k
characters). GCode system reminders are stripped.

Subagent profile prompt: GCode's `system` messages are still dropped, because they carry GCode's own
prompt (tool lists and so on). A subagent's profile prompt (agent `.md` body) reaches agy through a
separate path: child runtimes set `subagentContext.profilePrompt` (`core/src/runtime/methods/subagent.ts`,
without persistent memory), `createAgentSessionContext` copies it to `agentSession.instructions` for
subagent sessions only, and `buildAgentPrompt` puts it in a `<agent_instructions>` block first, but only
when a new agy session is created. A reused session does not resend it, because agy already has it.
Main sessions never set `instructions`.

Permissions (`requestAgentPermission`): read / search / think / fetch kinds are always allowed.
Otherwise the request goes to the runtime `permissionBroker` (rule
`antigravity.agent_action`, no "always allow") and emits `PermissionRequested` /
`PermissionResolved`; yolo and guarded modes allow, edit mode allows edit / move / delete kinds,
auto mode rejects. Read-only sessions (plan mode, or a tool allowlist without a file-writing
tool, §1 rule 7): agy is started with `--sandbox` and every non-read action is rejected.

Model availability has one owner: the `ProviderRegistry`. The picker, the workflow model catalog,
selection validation and subagent resolution all read it. `ProviderRegistryService` gets an
optional `externalSource` (`packages/provider/src/sources.ts`, `ExternalProviderSnapshot`) merged
after resolution (configured providers win on id clashes). `AntigravityRuntime`
(`bootstrap/src/antigravity/antigravity-runtime.ts`) is that source: it publishes provider
`antigravity` with the models from `catalog.json` while at least one account exists. The
provider's access / api config is a placeholder the registry needs and is never used:
`ApiProviderModelRuntime` asks its `AgentModelFactory` (`agentModels`, the same runtime) first
and only falls back to the AI SDK adapter for other providers.

There are two registries. The CLI process uses one for turns and subagent resolution. The services
host uses the other for the `model-selection` RPC, which the GPUI Settings › Subagents model
picker reads. Both registries must publish the same provider. The catalog → provider builder,
`createAntigravityProviders`, lives in `packages/provider/src/antigravity-provider.ts`. The
services host reads the CLI-written `accounts.json` and `catalog.json` through
`createAntigravityCatalogFileSource`, in `packages/provider-node/src/antigravity-catalog-file-source.ts`.
That source only reads. It polls both files' stats every second, and its revision is a hash of
the file contents. The CLI stays the only writer.

```mermaid
sequenceDiagram
  participant C as CLI AntigravityRuntime (writer)
  participant F as accounts.json / catalog.json
  participant W as services file source (read-only)
  participant S as services ProviderRegistry
  participant G as GPUI Subagents picker
  C->>F: atomic write (temp + rename)
  W->>F: stat poll sees mtime/size change
  W->>S: onDidChange
  S->>F: read both, revision = content hash
  S-->>G: model-selection view (on next getView)
```

Before 2026-12-03 only the CLI registry had the provider, so the picker showed no Antigravity
models even after sign-in.

Catalog: `session/new` returns the `model` and `thought_level` config options; the host reports
them, the runtime writes `catalog.json` and emits a registry change. It is read again when the
account in use changes, on the Settings refresh button, and at startup when missing. Models get
a 1,000,000 context window (agy compacts on its own, GCode never auto-compacts these threads),
65,536 max output tokens and reasoning levels = agy's thought levels with agy's current value last
(registry default), or a single `default` level.

`apps/zcode-cli` and `packages/{shared,provider}` are unmanaged in `architecture-policy.yaml`, so
new code goes into existing files or new files with a policy entry; check with
`bun run architecture:check --changed`.

### Protocol (GPUI-only, same pattern as `secrets/sync`)

All schemas strict, in `packages/shared/src/zcode-protocol/index.ts`. API keys are write-only
(never returned in a view); the CLI stores them in the OS credential store.

| Method / notification              | Params → result                                                                                                                            |
| ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| `antigravity/read`                 | `{ refresh? }` → `{ view }`                                                                                                                |
| `antigravity/mutate`               | `{ operation }` → `{ view, accountId? }`; operations `addAccount`, `updateAccount`, `removeAccount`, `reorderAccounts`, `setActiveAccount` |
| `antigravity/signIn/start`         | `{ accountId }` → `{ flowId, authorizationUrl? }` (key-based methods finish immediately, no URL)                                           |
| `antigravity/signIn/complete`      | `{ flowId, callbackUrl }` → `{ view }` (phone / remote paste)                                                                              |
| `antigravity/signIn/cancel`        | `{ flowId }` → `{ view }`                                                                                                                  |
| `antigravity/signOut`              | `{ accountId }` → `{ view }` (Google: agy's ACP `logout`; key: delete the stored key)                                                      |
| notification `antigravity/changed` | `{ view }` — browser sign-in finished, account list or account in use changed                                                              |

`view = { revision, cli: { status, version?, message? }, activeAccountId?, accounts[] }`;
`account = { accountId, label, authMethod, gcpProject?, gcpLocation?, hasApiKey, status
(signed-out | signing-in | signed-in | error), message? }`. No usage or quota fields.

## 5. Phases

1. **Spec + protocol** — done 2026-11-16, revised 2026-11-20 (rotation and usage removed,
   `activeAccountId` / `setActiveAccount` added).
2. **ACP client** (adapters) — done 2026-11-16: JSON-RPC over stdio, tested against a fake ACP
   agent.
3. **Accounts + sign-in** — done 2026-11-17 (backend + GPUI Settings); 2026-11-20 **Use** button
   and "In use" marker.
4. **Model executor + agent host + registry source** — implemented 2026-11-20 (§4), tested
   against the fake ACP agent (adapters host, core agent session context, bootstrap runtime
   chain registry → model factory → executor → agy). Not yet run against the real agy.
   4b. ~~Interactive-only, as in T3~~ (2026-11-20, superseded 2026-12-03 by the updated terms).
   4c. **Subagents allowed** — 2026-12-03 (§1 rules 5 and 7): `userDriven` removed, Settings ›
   Subagents offers Antigravity models again, a write-free tool allowlist makes the agy session
   read-only (sandboxed).
5. **GCode tools over MCP** — stdio bridge entry in the backend exe that relays agy's MCP calls to
   the runtime's `executeToolCall` (same permission path as native tools). Verify whether agy
   needs `--process-per-session` for this (docs say so for HTTP MCP).
6. **Picker polish + agy's own subagents** — Antigravity group in the composer picker; show
   agy's native subagent batches (T3 reads them read-only); maybe agy-managed install / update
   like T3; hide from aux-model selectors (helper calls on these
   models fail by design, §4). Report token usage if agy starts sending it (currently empty).

## 6. Acceptance scenarios

1. One Google account and one key account; **Use** on the key account makes new threads run on
   it; GCode never changes the account in use by itself, also not after a quota error.
2. Switching Google accounts: Sign out (agy `logout`, with the shared-login warning), Sign in
   (agy's link), and the Windows credential entry is only ever touched by agy.
3. Main thread on `antigravity/<gemini model>`: streamed text, agy tool cards, permission prompt
   approve/deny, stop cancels within the ACP cancel round trip.
4. Settings › Subagents offers Antigravity models. A subagent `.md` with
   `model: antigravity/<id>` runs on agy: agy tool cards in the subagent view, its final text is
   the report to the parent. With `permissionMode: plan` or a write-free `tools:` list it runs
   sandboxed and edit / execute requests are rejected without a prompt. A visual-judge on agy
   reads a PNG path with agy's own file tool (live check; GCode's Read is not offered to agy
   until phase 5).
5. Quota error from agy (fake agent): the turn fails with agy's message; no retry, no switch.
6. Backend restart: thread resumes on the same account via `session/load`.
7. Phone: sign-in via callback paste; Antigravity model selectable.

Verification: `bun run typecheck`, `bun run lint`, adapters/core/bootstrap tests one file at a
time, `cargo test` in `apps/zcode-gpui`, then a live run.

## 7. Risks / open points

- `--gemini-dir`, `--app-data-dir` and `GEMINI_HOME` are undocumented; pin a minimum agy version
  and surface clear errors. T3 recommends agy 1.5.12+; the installed agy is 1.5.9.
- The forum reply is not a policy page; written confirmation in the FAQ would remove the
  remaining doubt.
- Open: GCode features that run turns without the user typing (goal auto-continue, scheduled
  prompts) on an Antigravity thread are not blocked yet; decide with the user whether they count
  as "interactive".
- agy owns its context and compaction; GCode's token/context meter is approximate for these
  threads.
- Older agy releases only offer non-Gemini models to allowlisted clients (t3code note); expect
  Gemini-only model lists on some versions.
