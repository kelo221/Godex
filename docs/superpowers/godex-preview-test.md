# Godex account preview acceptance

## Native models and chat

On a clean Godex desktop profile, open Model settings. Confirm a ChatGPT
sign-in action and no preset or API-key form. Simulate two model pages and
select a non-default model and reasoning level. Verify the composer and
settings agree, and only the selected account's supported efforts appear.
Verify refresh, empty catalog, sign-out and stale replies. Keep old provider
files untouched. Test text, follow-up, cancellation and failure using an
offline server. Confirm no native message goes to the compatibility server,
including on login failure. Check legacy sessions and phone routing separately.

## Task tracking and branding

Verify the Godex name and existing G-and-cursor on Windows, Android and
the browser extension. Preserve Android pairing across an in-place update.
In an isolated session add tasks, change their priority, edit and complete
one, remove another and collapse the list. Reopen, resume after compaction
and change models. Verify pending work stays visible, completed items stay
complete, repeated plan events are idempotent and child progress stays with
its parent. Compare two conversations and two workspaces. Confirm the next
request includes remaining work once without changing the displayed draft.

## Memory parity

Use an isolated desktop window with two scratch Codex homes. Seed a summary
with a thread ID and cwd, another project, and a standalone note. Check parity
without writes. Filter, import missing, repeat and verify unchanged source,
stable counts and no duplicates. Change a source and separately edit a target.
Inspect both versions, apply one update, and verify conflicts survive bulk
imports. Test stale selections, linked paths and sensitive files outside the
allowlist. Restart twice with startup checks on and off. No automatic import.
Verify that the existing GCode memory control is clearly distinguished from
the Codex importer. Check stale review clicks cannot apply hidden or filtered
items and that repeated clicks have no effect while a job is running.

## Nosferatu

Open an isolated main window in the desktop preview. Check the draft, Add
menu and account panel use the charcoal surfaces with warm primary actions,
Geist labels and distinct muted text. Switch access levels in the fixture
and check that only Full access gets the orange warning. Compare Markdown
and terminal text with the shared palette. Check the Android build uses
the same tokens. No setting or history migration is required.

The Windows chat fixture seeds the GPUI draft choice and the matching
loopback provider. A single scripted read must lead to the Markdown
answer even when the client appends context after the tool result.
Verify that the chat canvas is Coffin black and distinct from the sidebar.
TypeScript fences must highlight common JavaScript syntax with Nosferatu
when the embedded Syntect grammar set has no TypeScript grammar.

## Local build

Use Bun and Rust from the repository root. The Codex workspace selects its
own Rust toolchain. Initialize the submodule once per checkout. Rebuild the
backend after changing its pin. The frontend and the Rust integration crates
can then be rebuilt independently.

```powershell
git submodule update --init -- upstream/codex
bun run test:godex-sources
bun run build:godex-backend --gc
bun run test:godex
bun run test:browser
cargo test --locked --manifest-path apps/zcode-gpui/Cargo.toml --features godex-preview
bun run dev:godex-account
```

Omit `--gc` if cargo-gc is unavailable. The staging script verifies V8
artifacts using the pinned Codex checksums and copies the native helpers
into `apps/zcode-gpui/target/debug/codex`. The app uses that adjacent
directory exclusively. For local release staging, add `--release`.
The existing GPUI release pipeline still ships GCode.

The automated integration tests use temporary homes without signing in.
They cover app-server discovery, ephemeral worker and explorer startup,
and isolated TypeScript cells with a synthetic tool. A Windows test config
selects the unelevated sandbox only for its disposable workspace. These
checks do not start a model turn. The account preview leaves chats on GCode.

## Manual checks

For disposable checks launch the preview executable with
`--isolated-settings --settings-section general`. Use a test account.

For the composer launch the same preview with `--isolated-settings` alone.
Check the bottom toolbar at 1,440 and 900 pixels wide. Verify that Add
and permissions are on the left followed by a visible Quiet mode toggle.
Toggle twice to verify folding and restoration. In a legacy chat open Add and test file
selection and auto-compaction when a model is configured. Select a model and
effort, then check the microphone, if installed, and circular Send on the
right. Verify that Plan can be toggled without changing permissions. During
an active turn check Stop, draft queueing and modified Send.

1. Launch the preview, then open Settings → General or Model settings. The
   private server checks the account at startup without opening a browser.
   Expect the ChatGPT account card to identify new read-only Codex chats
   and existing GCode chats. A default build and phone client omit this card.
2. With the bundle absent in a test copy, click **Check account**. Expect a
   retryable error even with a Codex CLI on PATH. Restore the bundle and
   retry. A fresh profile should show a signed-out state and **Sign in**.
   In disposable settings mode verify that the server uses only
   `<disposable root>/data/Godex/codex`. In an ordinary profile use
   `%LOCALAPPDATA%/Godex/codex` on Windows or `$HOME/.godex/codex` elsewhere.
3. With a test account, click **Sign in** once. Expect one browser handoff.
   Cancel in General before granting access. Verify that the worker exits,
   any late browser completion is ignored and a new check is possible.
   Repeat with Settings closed during login. Check that neither log output
   nor the card contains a sign-in URL, email, token or server response.
4. Complete a separate test sign-in. Confirm the plan and model count after
   readback. With a failing model catalog, confirm the signed-in state and
   **Sign out** remain available. Click **Sign out** and verify signed-out
   status with a fresh check. Confirm the existing Codex account and GCode
   conversations are unchanged.
5. Verify the controls and descriptions in English and Simplified Chinese,
   including a narrow desktop window. Repeat a check while a chat is active
   and verify navigation and streaming remain responsive.

## Codex usage

1. Click the **Codex usage** row above Settings. Verify that General opens
   and checks the account without starting a browser login. With a signed-in
   test account, compare the reported five-hour and weekly windows with the
   server response. In either window order, a 10,080-minute window with
   32% used and a future reset must show 68% remaining. Check
   that the reset date, local time and UTC offset correspond to the server
   timestamp, including when a daylight saving transition falls before reset.
2. Compare the General and Usage stats cards. Close Settings and confirm
   the sidebar shows **Weekly limit** with a bar proportional to the weekly
   percentage left. Hover twice a minute apart with a short limit and
   verify a fresh countdown and the same exact local reset time. Check zero,
   full and unavailable weekly balances, including expiry between hovers.
   Reopen General and refresh after the server changes its usage figures.
   All three views should reflect the new values. Sign out and confirm that
   none retain the previous account's usage.
3. With a test response missing the weekly window or reset timestamp,
   verify that General does not invent a weekly balance or a reset date.
   Check a failed usage request too. The plan, **Refresh** and **Sign out**
   must still be available. A failed model lookup should leave successfully
   retrieved usage visible.
4. With a reset timestamp in the past, expect a prompt to refresh. Verify
   that the app does not assume the account has returned to 100% remaining.

### Antigravity desktop acceptance

1. With ChatGPT signed out, open Model settings and refresh Antigravity. Verify a missing executable or login shows an actionable message, and a fixture with valid models offers the reported variants. Inspect remaining quota and reset times.
2. Select an agy model in a new chat. Send a fixture prompt, follow up on the same agy session, then stop a running reply. Confirm Codex history never receives an agy session id. No provider switch on failure.
3. Start a Codex thread. Verify delegation defaults off, explicitly enable an agy model and use a fake tool request to test one bounded delegation. Reject unknown tool requests and permission requests. No live paid test.
4. Verify the transcript shows the chosen delegate model, task and completion or interruption. Hover a quota bar for a live countdown and local reset time. An absent reset stays unknown.

The standard `bun run test:godex` suite must work without agy. Run `bun run test:godex-agy` separately on an authenticated installation to query its catalog and quota and create and reopen an empty Plan mode session. The live checks send no prompt.

### Codex mode control

Check that `/plan` switches locally, that `/plan review` sends only the task, and that reloading a chat retains the proposed plan.

In a desktop draft verify Ask for approval is selected. Choose Approve for me using the mouse and keyboard, then toggle Plan on and off. Plan must show read-only, and returning to Regular must restore the prior access. Verify a new draft and separate threads are isolated. In a mock server verify collaboration and sandbox settings on start and resume, proposed plan streaming and question answers, cancellation and permission mismatch. Test the real bundled server in a temporary signed-out home, with no paid prompts.

### Native permissions and explorer acceptance

Use the isolated desktop to select and cancel Full access, switch between Plan and Regular, and inspect the three profiles. Exercise approve/decline and cancellation with synthetic command and file requests. Check subscription, navigation and sidebar requests for native IDs. Verify Windows can run a harmless sandboxed command through the bundled server. Test a read-only explorer tool, stale and duplicate calls and Stop without a paid prompt.

In a signed-in preview compare the picker with visible model/list results. Send an English Plan task in a repository with Chinese guidance. Check separate commentary and plan headings live and after reopening. Run ./scripts/check-workspace-readonly.ps1 on Windows or use --no-fetch elsewhere. During a long task submit Steer, then Queue twice. Verify one steer and two consecutive turns on the original thread. Reverse the preference with modified submit. Stop with pending input and verify recovery without resubmission. Repeat while switching chats.

Open Tasks in the right dock. Add, reorder, edit and check tasks, switch chats with an unfinished edit and verify the composer draft remains intact. A native turn/plan/updated must appear in this same board.

Use mock transports only. Set Subagents → Explore to Antigravity Gemini 4 Hydrogen Low. Restart with the direct chat catalog empty. Without opening Settings, start three parallel calls under Astra Medium. Expect only gemini-4-hydrogen-low, even after restart. Remove the variant from the ACP handshake, clear the override or corrupt it and repeat on new and resumed threads. Expect zero child prompts and normal parent chat. A pending direct-chat refresh must not affect Explorer routing. Select Codex with an available effort and request three tasks. Expect zero starts before approval, one start after Allow once, no start for Decline, and no pending start after Stop. Check stale replies, duplicate IDs and a fifth call are rejected.

In a new Codex chat with Voice and Code search enabled use FindFiles and SearchCode on a known fixture, then request a short Speak completion. Verify the transcript, muted/focus gate and separate tool replies. Disable both settings and check that saved tool calls cannot execute. Reopen without playback. Test stale call IDs, concurrent searches, malformed arguments, workspace changes and stop. Check that the helper exits on idle and app shutdown.

The opt-in Rust test `app::native_chat::tests::live_luna_fff_and_speech` uses authenticated GPT-6-Luna Low and can play audio. Build the GPUI library tests with `cargo test --locked --manifest-path apps/zcode-gpui/Cargo.toml --features godex-preview --lib --no-run`. Place a copy of the resulting test executable alongside the prepared debug bundle's `codex` folder containing the app server and FFF helper. Run the copy with `--exact app::native_chat::tests::live_luna_fff_and_speech --ignored --nocapture`.

Open a new local chat. Have Luna Low list models, query agy, add a unique task, read it back and diagnose invalid JSON. Verify the same task appears once in Tasks after replay and another chat cannot see it. Manually mark it done and repeat a pending update. It must remain done. Reject invalid todo batches atomically. Reject outside paths, disabled diagnostics and project execution in Plan. Check scoped session, workflow and reminder lists.

For the remaining desktop tools use the same test binary with `--exact app::native_chat::tests::live_luna_desktop_tools --ignored --nocapture`. This creates a signed-in test chat, renames it and accesses agy quota. It requires the packaged workspace backend in `dist/Godex`. The test verifies a workflow marker, a task board change and removal of the temporary reminder. The fixture has no completed workflow runs, so a separate regression covers run detail and filtering.

For a fresh desktop Codex chat, test a multi-step edit and verify each row stays open until its review has evidence. Hover a checked row to inspect the verification summary. A made-up reference, missing task, later edit or failed check must prevent success. Simulate an incomplete final response and expect exactly one visible automatic review. A second incomplete response leaves the board open and queued input recoverable. Verify a simple answer and Plan mode finish without review. Run the signed-in Luna fixture with real checks.

Use `--exact app::native_chat::tests::live_luna_task_verification --ignored --nocapture` with the signed-in test binary. The disposable Rust sample has a random marker. The test requires real FindFiles, SearchCode, TodoRead and TodoVerify calls, at least two verified tasks and a successful final phase.


### Explorer CodeGraph permission

Replay an ACP announcement and matching permission request for codegraph/codegraph_explore with a query only. Verify one allow_once and an answer. Repeat with a stale session, changed arguments, alternate server, shell, write, outside projectPath, persistent-only option, replay or direct chat. Expect no grant. A blocked Explorer must identify the permission failure without exposing the query or guessing quota.

### Desktop continuity and proposed plan acceptance

Use isolated fixtures, no paid requests. Open A then B. Select an A session, open Tasks, restart, and expect A expanded. Verify explicit B wins and removing A clears its saved activation. Choose AutoReview and Plan, restart and verify the same chat and project draft. A confirmed Full access chat must not grant Full access to another draft or project. Check live and replayed local message times, missing item times, and older undated rows.

Replay a Plan turn with commentary, plan deltas, a completed plan and a separate final reply. Expect one proposal with its own local timestamp. Verify only the latest finished proposal is actionable. A checklist, cancelled turn, outstanding prompt, switched thread, queued follow-up or stale click cannot approve. Stay in Plan sends nothing. Implement switches to default collaboration in the same thread, submitting exactly one "Implement the plan." with the existing approval profile. Check rejection preserves the draft and Plan mode.

From cold startup invoke ListModels with a mocked Antigravity catalog and ChatGPT snapshot. Compare the reply, expanded row and reopened history. Verify Neon appears as a model, unavailable providers have an explicit status, and both unavailable fails. Verify the direct model selection remains untouched.

Replay a synthetic worktree command start, completion and duplicate completion. Expect one card with command, directory, exit code and redacted output. Check a stopped command, a different thread and replay. No real Git command is needed. In Plan mode allow optional TodoWrite and TodoRead, refuse TodoVerify and avoid an automatic review turn. Answer a simple question with no checklist. On approval retain the board for implementation.

Reopen a legacy thread ending in a completed native plan and a separate answer. Expect Plan with Ask and an approval action. Switch to Regular and reopen it. The explicit selection wins. Later turns and interrupted turns cannot offer old plans.

In Godex, hover the wheel next to the model after a Codex response. Compare used/max and average cache percentage with the reported latest and cumulative counters respectively. Check a low rate and a zero rate. Switch to a blank chat and back, check that only the measured chat shows the wheel. After compaction verify reduced occupancy.

Open a completed assistant reply with one ordinary link to a comparison PNG and four ordinary links to local captures. Expect five thumbnails below the original clickable labels. Click one to open the existing viewer. Repeat after reloading history. Duplicate embeds, code samples and web links must add no extra thumbnails.

Open a Codex thread with a timestamped reply. Check the composer countdown falls once per second, expires at 30 minutes, and restarts on a new message. Switch threads and reopen history to verify elapsed time. Antigravity and empty drafts have no timer.

With Explore on Hydrogen Low and a saved Neon-Review on Neon High, list profiles and request a named review in both new and pre-upgrade threads. Confirm Neon High receives only the saved prompt and task. Check an ordinary Explore still uses Hydrogen Low. A disabled or missing name, mismatched call, malformed input or provider failure must not launch a replacement. No paid calls needed for fixture checks.

Open a legacy Astra chat after reload and check the hover card against its provider rule (272K) and reported cache average. Test 0%, 50%, high rates, and missing telemetry in the shared renderer. Compare native Codex with its own usable limit.

In a native Codex draft and a resumed thread with the legacy runtime stopped, type /. Check /plan and filter /ta to find an enabled take skill. Pick by mouse and keyboard, ensure the draft is editable and no prompt was sent. Refresh, switch workspaces and verify old menus cannot overwrite the new draft. Disable a skill, refresh, confirm it disappears. Exercise discovery failure and retry without losing /plan. Legacy slash tests must continue to pass.

Open a thumbnail. Wheel up over a detail, watch the zoom percentage, drag to pan and wheel down to fit. Check sharp pixel boundaries at 2× and 8× and no transcript scroll. Copy image at a cropped zoom and paste into an image editor. Expect original dimensions and colors. Check click toggles fit and actual size, Escape and backdrop still close.

On native Codex, paste a clipboard image into a draft and a resumed thread, attach a WAV and a short MP4 using + and file drop. Check removal and attachment-only send. Inspect turn/start with a fixture and ensure images and audio become localImage and localAudio. Check video frames and optional audio without submitting a live prompt. Confirm an incompatible model keeps the WAV draft, and no media leaks into another turn or legacy upload.

### Native activity
Replay concurrent native workers, finish one and inspect Review and Agents → Finished. Open a detail, switch chats, then reopen provider history. Expect distinct rows, original routing where supplied, no legacy Open or Stop. Replay a fileChange for AGENTS.md, verify one visible edit and its actual success or failure. Check legacy directory navigation separately.

In native Review, submit pending, active and completed tasks. Compare counts and verification state with Tasks, edit a task, switch sessions and reopen. Check that the first list expands and subsequent updates respect manual collapse.

Replay a named Antigravity worker and a generic explorer. Only the generic route carries Explorer. Replay CodeGraph requests with projectPath under the workspace and read-only options, then try changed arguments, outside paths, replay and shell. Verify only the matching scoped read gets a single grant.

Select a native running Neon card without a child session ID in the Agents dock. Ensure the Agents detail is selected and the draft and parent stay put. Replay concurrent tool and response updates. Confirm no cross-talk or stale updates after completion. Open the finished card and inspect the report. Back returns to the worker list.

Complete a named reviewer, reopen its parent and send a follow-up by agent ID. Verify ACP session/load or Codex thread/resume uses the original session, identical route and sandbox. Try a foreign parent, changed model, duplicate call and missing ID. All must fail without a new launch or quota fallback.

While a worker runs, steer the parent. Verify one live ID, parent-mediated message delivery and same-session completion. Check mismatched IDs, missing acknowledgments, stop and late results. Click Open in the transcript then a nested agent and Back twice. Both levels are read-only and preserve the original draft and workspace.

Replay twelve failed native Explorers plus one completed and one running worker. Review and Agents show the live worker and Finished · 13 · 12 failed. Expand, inspect separate failed attempts, collapse, switch chats and check the default. Replay repeated invoke_subagent notifications and verify consecutive counts in both views.

On Windows run the nested console visibility probe and a cold ListModels lookup. Repeat the lookup without a provider process, refresh the provider and check that the new catalog wins. No visible console, chat model change or delegation toggle.

Use a worktree-local index with a Rust file different from the parent and an unsupported shader. Replay codegraph_explore with an absolute projectPath and a file span query. Verify changed Rust content, a single grant and denial for changed or outside arguments. Supply shader text directly for the read-only review.

### Desktop interaction regression sequence
In two chats, send an urgent update to the background chat, then finish it. Check the unread indicator, one notification per event when unfocused and no replay alert. Switch back, press Enter with a blank answer and verify the card remains. Submit a typed answer once. While an approval is open, deliver two MCP requests, remotely resolve the second, then dismiss the first approval. Verify the remaining request and its exact response ID. Test required numeric and Boolean fields, an explicit HTTPS open and a declined form. Stop with a second request pending. Check live and reopened activity after web search, image viewing, compaction and a failed MCP call. Refresh a renamed idle session beside a busy one and verify order, draft and active work.
