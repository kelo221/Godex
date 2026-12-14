# Godex account preview acceptance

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
Toggle twice to verify folding and restoration. Open Add and test file
selection and auto-compaction when a model is configured. Select a model and
effort, then check the microphone, if installed, and circular Send on the
right. Verify that Plan can be toggled without changing permissions. During
an active turn check Stop, draft queueing and modified Send.

1. Open Settings → General. Expect a Godex account preview with **Check account**
   and a reminder that chats still use GCode. Opening General must start
   neither a server nor a browser. Verify that a default build and a phone
   client omit this card.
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
