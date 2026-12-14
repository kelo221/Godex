<p align="center">
  <img src="apps/zcode-gpui/assets/brand/gcode-mark.svg" width="88" height="88" alt="Godex">
</p>

# Godex

Godex is a native Rust desktop for coding with agents. It pairs a [GPUI](https://github.com/zed-industries/gpui) interface with a private build of the [OpenAI Codex app server](https://github.com/openai/codex) and includes an Android remote and a browser extension.

> [!IMPORTANT]
> **Migration preview.** Desktop chats default to Codex through your ChatGPT account. You can also choose Antigravity through the official `agy` CLI. Both support text turns, follow-ups and Stop. Previous GCode chats and the phone client still use the compatibility runtime. The last committed GCode version is on [legacy/gcode](https://github.com/kelo221/Godex/tree/legacy/gcode).

## What you can try

| In the desktop preview | What it does |
| --- | --- |
| **Settings → Model settings** | Choose **Sign in** to use the native ChatGPT flow. Pick a model and reasoning effort from the account catalog here or in the composer. The preview checks the account at startup. No API key or separate Codex CLI installation is required. |
| **Weekly limit** | The sidebar bar shows the percentage **remaining**. Hover to see the countdown and local reset time when Codex supplies them. |
| **Plan** | Toggle **Plan** beside the approval menu or enter `/plan` followed by a task. Codex can inspect files and ask questions. Switch Plan off to restore this chat's permissions for implementation. |
| **Permissions** | **Ask for approval** allows workspace edits and prompts for actions like external edits and network access. **Approve for me** uses Codex auto-review. **Full access** removes file and network restrictions after confirmation for this chat. New chats default to **Ask for approval**. |
| **Follow-ups** | While Codex is running, choose Steer or Queue in General settings. Ctrl+Enter (Cmd+Enter on macOS) reverses the choice for one message. Queued messages run in order after successful completion. Pending drafts live in this app session. |
| **Explorers** | Configure **Settings → Subagents → Explore** before starting a new Codex chat. Up to four read-only tasks can run per turn. Each Codex task needs **Allow once**. Without an available selection, exploration is disabled. Older threads keep their original tools and must pass the same checks. |
| **Voice and code search** | Enable Voice or Code search in Settings, then start a new desktop Codex chat. The main agent can use `Speak` for spoken updates and FFF 0.12.0 for `FindFiles` and `SearchCode`. Existing threads keep their original tool list. See the [tool comparison](docs/superpowers/godex-tool-audit.md). |
| **Antigravity** | Refresh the installed CLI's [models and quota](#antigravity) independently of ChatGPT. Use it for direct chats or enable a Codex delegate. |
| **Settings → Memory** | Compare supported notes from your existing Codex home, review differences and import selected missing memories into Godex. Conflicts stay available for review. |
| **Tasks** | Open an existing desktop chat and select **Tasks** in the right panel. Add, reorder, edit or check off tasks. Unfinished steps and reported subagent work persist per conversation. New Codex chats mark reported work **Needs check** until the agent links each task to an observed check. Hover a **Verified** task for its evidence. Godex can spend one additional turn on review before pausing and restoring queued drafts. |
| **Desktop tools** | In a new Codex chat, ask for a model list or agy quota, task board updates, diagnostics, session history, a chat rename, or saved workflow and run details. One-shot reminders appear in the chat while Godex stays open. See [tool coverage](docs/superpowers/godex-tool-audit.md) for permissions and limitations. |
| **Agents and activity** | Inspect running agents in a side panel. Quiet mode folds routine activity while keeping plans, questions and replies visible. The interface uses Geist and the Nosferatu palette. |

The [Android remote](apps/zcode-gpui-android/README.md) connects to your desktop. The [browser extension](apps/zcode-browser-extension/README.md) works with the native browser host. Both retain their existing installation IDs.

### Antigravity

1. If you already use `agy`, keep your current login. Otherwise install the Antigravity CLI and run `agy login` in a terminal.
2. In **Settings → Model settings → Antigravity**, choose **Refresh**. The app reads `agy models` and `agy usage --json`. Hover a quota bar for its countdown and local reset time when available.
3. For a direct chat, choose an Antigravity model in the new chat's composer. Each variant includes its advertised reasoning level. The provider stays fixed for that chat. Godex can resume an agy session for follow-ups in this window. Reopening its history after restarting Godex is still pending.
4. For parallel explorers, set **Subagents → Explore** to Antigravity Gemini 4 Hydrogen with **Low** effort. Explorer checks the saved variant automatically when called. Keep a ChatGPT model in the composer. Each explorer uses its own sandboxed session with only the assigned task. Direct chat and the delegate switch remain independent.
5. To let Codex request a second opinion, select the Antigravity model in Settings and enable **Allow Codex to delegate** before starting a new Codex chat. Codex may send one task per turn to that model in the same workspace. The transcript shows its model, task and status. Changing the Antigravity model or closing the window turns delegation off.

Direct chats, Antigravity explorers and delegates run through `agy acp` in sandboxed Plan mode. Only Antigravity explorers may receive one-time permission for a query-only `codegraph_explore` call on the configured `codegraph` server. Godex denies other Antigravity permission requests. The CLI controls its own tools and account. Godex does not copy tokens, rotate accounts or retry a failed request with a different provider. Antigravity tasks use your Antigravity quota.

### What still runs separately

The Rust integration tests exercise restricted Codex agent threads and TypeScript Code Mode with the Codex V8 host. Godex supports one-time command and file approvals. Native desktop chats still lack persistent approval rules, attachments, slash commands beyond `/plan`, nested agent orchestration and Code Mode. Workflow, plugin, memory and secret handling need parity checks before switching over. See the [migration specification](docs/superpowers/specs/2026-12-14-godex.md) and [preview acceptance checklist](docs/superpowers/godex-preview-test.md).

## Run the preview from source

Use Git, Rust via rustup, the platform's native build tools and Bun 1.4.3 or later. On Windows, install the MSVC C++ build tools and Windows SDK. The first server build downloads Rust dependencies and verified V8 artifacts. Node.js is unnecessary for this development path.

```sh
git clone --recurse-submodules https://github.com/kelo221/Godex.git
cd Godex
bun install --frozen-lockfile --ignore-scripts
bun run build:godex-backend
bun run dev:godex-account
```

This opens General settings. Sign in, then open Model settings or start a new chat. For legacy chat, also [build the GCode workspace packages](apps/zcode-gpui/README.md#bun-source-setup). The plain `bun run dev:gpui` command starts the compatibility build with the previous provider editor.

The preview uses a separate Codex home under `%LOCALAPPDATA%\Godex\codex` on Windows or `~/.godex/codex` elsewhere. Sign in separately, even if you already use the Codex app. Existing GCode conversations and settings stay in their original store.

## Working on Godex

| Component | Source |
| --- | --- |
| Desktop, transcript and composer | [apps/zcode-gpui](apps/zcode-gpui/README.md) |
| Account, usage, thread permissions and plan events | [crates/codex-bridge](crates/codex-bridge) |
| TypeScript transform and Code Mode host adapter | [godex-typescript](crates/godex-typescript) · [godex-cells](crates/godex-cells) |
| Codex source | [upstream/codex](upstream/codex) · [build script](scripts/godex-backend.mjs) |

The Git submodule records the exact Codex revision. Keep integration changes in Godex. A frontend edit only requires rebuilding the frontend. With `cargo-gc` installed, you can pass `--gc` to `bun run build:godex-backend`.

### Existing clones

If your checkout still points at GCode, update its origin and initialize the new submodule after pulling the migration.

```sh
git remote set-url origin https://github.com/kelo221/Godex.git
git switch main
git pull --ff-only
git submodule update --init -- upstream/codex
```

### Updating Codex

Fetch in the submodule and replace `REVIEWED_SHA` below with the commit you want to test. Stage the new pin before building. The build checks that the checkout matches the Git index and has no tracked edits. Avoid merging Codex's main branch into the Godex tree.

```sh
git -C upstream/codex fetch origin
git -C upstream/codex switch --detach REVIEWED_SHA
git add upstream/codex
bun run test:godex-sources
bun run build:godex-backend
bun run test:godex
cargo test --locked --manifest-path apps/zcode-gpui/Cargo.toml --features godex-preview
```

Review the [desktop](apps/zcode-gpui/PARITY.md), [agent panel](docs/superpowers/godex-agents-test.md) and [activity](docs/superpowers/godex-activity-test.md) checks before committing a new pin.

## Origins and licenses

Godex is an independent community project. It grew out of GCode, a fork of [ZCode](https://github.com/zai-org/ZCode). The original history and several internal names remain for compatibility. OpenAI, Z.ai and Zed do not maintain this project.

See [LICENSE](LICENSE), [NOTICE](NOTICE.md) and [desktop third-party notices](apps/zcode-gpui/THIRD-PARTY-NOTICES.md). The server build includes the license and notices from the pinned Codex source.
