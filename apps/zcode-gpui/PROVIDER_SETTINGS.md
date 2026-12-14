# Model settings: provider management (GPUI)

Settings → Model settings matches the desktop "Model Provider" section for
API-key providers: a provider list on the left, the selected provider's card on
the right, editing written through the agent CLI.

## Product rules

Mirrors `packages/ui/src/settings/model-provider-section` (desktop):

| Provider kind                                        | Name | Base URL / API format | API key | Enable | Delete | Models |
| ---------------------------------------------------- | ---- | --------------------- | ------- | ------ | ------ | ------ |
| Custom (`effectiveConfig.group == "standard-personal"`) | edit | edit                  | edit    | switch | yes    | add / delete own / enable / reorder / test |
| Preset (`zai-family`, `bigmodel-family`), API-key access | read | read                  | edit    | switch | no     | enable / reorder / test; built-in models not deletable |
| Preset with `access.type == "zhipu-account"`         | read | read                  | hidden  | hidden | no     | as above |

- Left list: "Preset" group, then "Custom" group in `providerOrder`; each row
  shows the name and a status dot (disabled → muted, not executable or has
  issues → warning, otherwise success). Custom providers move up/down.
- "Add provider" replaces the detail pane with the template list
  (`providerTemplates`, localized name) plus "Custom provider".
- Text fields save on Enter or blur; the API key is masked with a show/hide
  toggle. Only changed leaves are written (desktop `ProviderDraftSave.ts`).
- "+ Add model" opens the add-model dialog (see below); an unknown model saved
  with the recommended config then shows its config issues in the list.
- Delete provider asks for confirmation inline.
- Test sends `provider/testModelConnectivity` for that model.

### Add-model dialog

Mirrors desktop `ProviderModelMetadataDialog` in `mode="add"`
(`ProviderCardSections.tsx`, `ProviderModelMetadata.ts`,
`ProviderModelDraftState.ts`, `useProviderModelDraft.ts`).

- Fields: "Smart configuration" switch (default on); Model ID (mono);
  context window; max output tokens (digits only, disabled until the ID is
  non-empty); collapsible "Advanced settings": input types (Text always on,
  Image / Video / PDF toggles), capabilities (structured output, native web
  search, mid-conversation system messages), ordered reasoning levels
  (add / remove), reasoning parameter mapping and max-output parameter mapping
  (option-map expressions, multi-line mono inputs).
- Smart mode: ~1.2 s after the ID stops changing (or on ID blur) the dialog
  sends `providerSettings/resolveModelConfig { providerId, modelId }`; the
  response's `inheritedConfig` fills placeholders and the values of controls
  the user has not touched. Only the response to the latest request is used.
  Saving in smart mode without a resolution for the current ID resolves first,
  then saves.
- Switching smart → manual fills empty context window / max output / mapping
  inputs from the current baseline; manual → smart resets the draft to the
  recommended defaults (keeps the ID).
- Save validates exactly like desktop `resolveProviderModelDraftCommit`
  (ID required and not already in the provider; positive integers; Text input
  required; reasoning levels non-empty, trimmed and unique; a reasoning map must
  be typed or inherited) and shows the error inline. The map expressions are
  compiled by the agent; a compile error comes back as the save error.
- Output: smart mode sends a sparse overlay (only explicit overrides), manual
  mode the materialized editable leaves (desktop `extractManualModelConfig`).
  A typed max-output mapping is an explicit `optionSpecs.maxOutputTokens.map`
  override in both modes (GPUI addition; desktop has no field for it).
- Enter in a single-line field saves, Escape / Cancel closes. The dialog closes
  only when the agent accepted the mutation; an agent error stays in the dialog.

### Edit-model dialog (2026-11-03)

Desktop `ProviderModelMetadataDialog` in `mode="edit"`. Every model row has a
settings button (gear, tooltip "Model settings") that opens the same dialog,
titled "Edit model".

- Prefill: the ID is the model's ID; Smart configuration follows the view's
  `useRecommendedConfig` (missing means on). Text inputs show the model's
  `personalExactConfig` values (desktop `createProviderModelDraftValues`), and
  toggles / levels show its `effectiveConfig`.
- Baseline: smart mode resolves with `personalConfig: {}`, so `inheritedConfig`
  is the built-in recommendation only, not the model's own saved overrides.
  The resolve is sent as soon as the dialog opens.
- Built-in models keep their ID (the input is disabled); custom models may be
  renamed. The duplicate-ID check ignores the model's own ID.
- Save sends `updateModel { providerId, modelId, nextModelId, config,
  useRecommendedConfig, basedOnRevision }`, where `basedOnRevision` is the view
  revision the dialog opened on. The agent calls
  `ProviderSettingsFacade.savePersonalModelDraft`; if the config changed
  meanwhile, the revision conflict comes back as the dialog error.
- The row's enable switch stays the owner of `enabled`; the dialog never writes it.

Not in scope (still desktop-only): Z.ai / BigModel account sign-in, coding-plan
status/quota/purchase panels.

## Ownership and protocol

`~/.zcode/v2/provider_config.json` has one writer implementation:
`ProviderSettingsFacade` + `ProviderConfigService` from `@zcode/provider`. The
desktop runs it in the Services host; GPUI reaches the same code inside the
agent CLI through two methods:

- `providerSettings/read { refresh?: boolean }` → `{ view }`
- `providerSettings/mutate { operation }` → `{ view, providerId? }` where
  `operation.type` is `createProvider`, `updateProvider`, `deleteProvider`,
  `reorderProviders`, `addModel`, `updateModel`, `deleteModel`,
  `setModelEnabled`, `reorderModels`. `addModel` takes optional `config` (model
  config object, `modelConfigDataSchema`) and `useRecommendedConfig` (default
  `true`). `updateModel` takes `modelId` (current ID), optional `nextModelId`
  (rename), `config`, `useRecommendedConfig` (missing keeps the model's mode) and
  the required `basedOnRevision`.
- `providerSettings/resolveModelConfig { providerId, modelId, personalConfig? }`
  → `{ inheritedConfig, effectiveConfig, issues }` (read-only; wraps
  `ProviderSettingsFacade.resolveModelConfig`, a `personalConfig` previews that
  draft overlay). Not serialized with mutations.

`view` is the facade's `ProviderSettingsView` (revision, templates, order,
providers with `effectiveConfig`, `personalConfig`, models, issues). It
contains API keys in plain text, exactly like the desktop page; it is never
logged by GPUI.

GPUI holds the last `view` as a cache only; every mutation response replaces
it. Requests are serialized per page (one in flight; controls disabled while
busy).

```mermaid
sequenceDiagram
  participant UI as GPUI settings page
  participant A as Agent (active workspace)
  participant F as provider_config.json
  participant B as Other workspace agents
  UI->>A: providerSettings/mutate
  A->>F: ProviderConfigService write (file lock)
  A->>A: registry refresh
  A-->>UI: { view }
  UI->>A: session/create probe (model catalog)
  UI->>B: provider/refreshRegistry
  B->>F: re-read
  B-->>UI: refreshed
  UI->>B: session/create probe (model catalog)
```

An agent built before these methods answers `-32601`; the page then shows the
read-only catalog it had before.

## Antigravity accounts (2026-11-17)

Plan: `docs/plans/2026-11-16-antigravity-acp-accounts-plan.md` (§0 lists the
agy 1.5.9 constraints). This section covers only the account management UI;
models come in a later phase.

Compliance (Antigravity Additional Terms, checked 2026-11-20): Godex never
reads, copies or swaps agy's Google login, never calls Google with it (so there
is no quota display), and never switches accounts on its own. Google sign-in and
sign-out go only through agy's own ACP `authenticate` / `logout`.

Product rules:

- The Models page nav gets a third group, **Agents**, with one row
  **Antigravity** (reserved selection id `gcode:antigravity`, never a provider
  id). Its dot is green when at least one account is signed in, amber when
  accounts exist but none is signed in or the CLI is missing, grey when there
  are no accounts.
- The detail pane shows: the CLI line (`agy <version>`, "not installed", or
  the unsupported message), a note that Godex uses one account at a time and
  never switches on its own (another Google account = sign out and sign in again
  through agy), the account list, and **Add account**.
- One account is **in use** (`activeAccountId`): the one the user picked, or
  the first account. Every Antigravity session uses it.
- Antigravity models can also run subagents and workflow steps (updated
  Antigravity terms allow calling agy as a subagent, plan §1 rule 5), so
  Settings › Subagents offers them like any other model. A subagent whose tools
  include no file-writing tool runs agy read-only (sandboxed, plan §1 rule 7).
- Each account row shows its label, method, status (Signed in / Signed out /
  Signing in… / Error), "In use" on the active account, and the agent's
  message. Its buttons are **Use** (other accounts only; sends
  `setActiveAccount`), **Sign in** (when not signed in), **Edit**, **Sign out**
  (when signed in), **Remove**, and move up / move down.
- The add/edit form has these fields: label, method (Google account; Gemini
  Enterprise; Gemini API key; Agent Platform), GCP project and location
  (Enterprise and Agent Platform only), and API key (Gemini API key and Agent
  Platform only, masked).
  - The key is write-only. On edit, a blank key keeps the stored one. The
    agent never returns a key.
  - The two Google methods are disabled in the method select while another
    account already uses the Google login: agy shares one Google login per
    computer.
- Sign in works as follows:
  - **Key accounts:** sign-in only validates the stored key, project and
    location.
  - **Google accounts:**
    - agy prints a link and opens the browser itself.
    - The pane shows the link with **Open** and **Copy**, a
      "callback URL" input with **Finish** (for when the browser runs on
      another device and the final `http://127.0.0.1:…` page fails to load),
      and **Cancel**.
    - The panel closes when a view shows the account is no longer signing in.
- Sign out and Remove ask for inline confirmation.
  - **Google sign-out** warns: "This signs agy out on this computer,
    including the agy you use in a terminal."
  - **Key sign-out** says the stored key will be deleted.
  - **Remove** of a Google account says the agy login itself stays.

Ownership: the agent's `AntigravityAccountService` owns `accounts.json` and
keys. GPUI caches the last `view`, and every response or `antigravity/changed`
notification replaces it.

- Mutations, sign-in and sign-out are sent one at a time; controls are
  disabled while one is in flight.
- The open form, the confirmation and the sign-in panel are GPUI-local UI
  state.
- `-32601` on `antigravity/read` means the backend predates the feature; the
  pane then says so instead of showing a list.

```mermaid
sequenceDiagram
  participant UI as GPUI Antigravity pane
  participant A as Agent (active workspace)
  participant G as agy acp (per account)
  UI->>A: antigravity/signIn/start { accountId }
  A->>G: spawn + authenticate
  G-->>A: stdout "Open the following link…"
  A-->>UI: { flowId, authorizationUrl }
  Note over UI: link panel (Open / Copy / paste callback)
  opt browser on another device
    UI->>A: antigravity/signIn/complete { flowId, callbackUrl }
    A->>G: GET loopback callback
  end
  G-->>A: authenticate resolves
  A-->>UI: antigravity/changed { view } (status signed-in)
```

Each workspace agent runs its own service over the same `accounts.json`.
Only the agent that made a change sends `antigravity/changed`, so a pane
re-reads when it is opened. Phone remote control does not reach these methods.
