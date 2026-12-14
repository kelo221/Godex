<p align="center">
  <img src="apps/zcode-gpui/assets/brand/gcode-mark.svg" width="88" height="88" alt="Godex">
</p>

# Godex

Godex is a native Rust desktop for coding with agents. It pairs a [GPUI](https://github.com/zed-industries/gpui) interface with a private build of the [OpenAI Codex app server](https://github.com/openai/codex) and includes an Android remote and a browser extension.

> [!IMPORTANT]
> **Migration preview.** You can sign in with ChatGPT, see your Codex usage and compare memories in the preview. **Sending a chat still uses the GCode runtime and its configured provider.** Signing in to Codex does not switch the model handling your messages. Keep using [legacy/gcode](https://github.com/kelo221/Godex/tree/legacy/gcode) if you want the last committed GCode version.

## What you can try

| In the desktop preview | What it does |
| --- | --- |
| **Settings → General → Godex account preview** | Choose **Check account**, then **Sign in** to use the native ChatGPT flow. Godex launches the pinned server privately and checks model availability. No separate Codex CLI installation is required. |
| **Weekly limit** | The sidebar bar shows the percentage **remaining**. Hover to see the countdown and local reset time when Codex supplies them. |
| **Settings → Memory** | Compare supported notes from your existing Codex home, review differences and import selected missing memories into Godex. Conflicts stay available for review. |
| **Tasks** | Open an existing desktop chat and expand the checklist above the composer. Add, reorder, edit or check off tasks. Unfinished steps and reported subagent work persist per conversation and are included as context on follow-ups. |
| **Agents and activity** | Inspect running agents in a side panel. Quiet mode folds routine activity while keeping plans, questions and replies visible. The interface uses Geist and the Nosferatu palette. |

The [Android remote](apps/zcode-gpui-android/README.md) connects to your desktop. The [browser extension](apps/zcode-browser-extension/README.md) works with the native browser host. Both retain their existing installation IDs.

### What still runs separately

The Rust integration tests exercise restricted Codex agent threads and TypeScript Code Mode with the Codex V8 host. Live Codex chat, approvals, nested agent orchestration and Code Mode still need to be connected to the desktop conversation loop. Workflow, plugin, memory and secret handling need parity checks before switching over. See the [migration specification](docs/superpowers/specs/2026-12-14-godex.md) and [preview acceptance checklist](docs/superpowers/godex-preview-test.md).

## Run the preview from source

Use Git, Rust via rustup, the platform's native build tools and Bun 1.4.3 or later. On Windows, install the MSVC C++ build tools and Windows SDK. The first server build downloads Rust dependencies and verified V8 artifacts. Node.js is unnecessary for this development path.

```sh
git clone --recurse-submodules https://github.com/kelo221/Godex.git
cd Godex
bun install --frozen-lockfile --ignore-scripts
bun run build:godex-backend
bun run dev:godex-account
```

This opens General settings. For compatibility chat, also [build the GCode workspace packages](apps/zcode-gpui/README.md#bun-source-setup) and configure a provider in Model settings. The plain `bun run dev:gpui` command starts the compatibility build without the preview controls.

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
