# Voice: agents speak to the user (GPUI desktop only)

Status: spec for the GPUI desktop voice implementation. Electron does not enable it.

## Native Godex chats

A new desktop Codex thread registers `Speak` when Voice is enabled and the speech service is available. The main agent shares the existing desktop voice worker and focus checks. Muting takes effect on existing threads. Start a new chat to add a missing tool. Restoring history displays prior calls without replaying speech.

## Product rules

- The main agent of a session gets a built-in **`Speak`** tool. It says one short plain
  sentence aloud on the PC, for: needing the user's attention (question, permission,
  blocker), a task being done, or a plan being ready. It is not for progress narration.
- **Mid-turn heads-ups (2026-11-14).** The agent may also say something worth hearing now and
  keep working (a decision the user may want to override, a long step finishing). It calls
  Speak with `kind: "info"` in the same response as its next work tool call, so the turn
  continues (see "Speak closes a turn"). Info heads-ups are rate-limited by the CLI: the
  first one in a turn always goes through. After that, at least 3 finished tool steps that ran
  a non-Speak tool and had no info Speak must pass. Otherwise the tool returns
  `{spoken:false, reason:"tooSoon"}` without asking the client. `attention`, `done` and
  `planReady` are never rate-limited. The counter (`SpeakCadence`, `core/src/tool/handlers/speak.ts`)
  has one owner, the session runtime. The handler claims the slot and
  `core/src/runtime/methods/turn-tools.ts` counts work steps. It resets when a new turn id is seen.
- **Only the PC speaks.** The Android phone build never contains the engine. Reverse RPCs are
  never forwarded to a phone (`remote/gateway.rs` `route_cli_line_to_phone` only forwards
  responses and owned `v4/conversation/frame` lines), so a turn started from the phone still
  speaks on the PC and the phone stays silent.
- **The spoken sentence is also shown as text (2026-11-03).** The transcript renders a Speak
  call's `message` like agent reply text, with a speaker icon in front, above the (collapsed)
  Speak tool row. It is shown whatever the call's result was, so a muted PC or the phone still
  sees what the agent said. Noise-free mode keeps it (Speak is not folded). The text appears
  once the tool input parses, not while it is still streaming.
- **Subagents never get the tool**, so parallel workers can't talk over each other.
- **Speak never asks for permission.** It is read-only with side-effect scope `session` (it only
  hands a line back to the client). It must not use `userInteraction`: the permission service
  asks for every tool in that scope before checking modes or saved "always allow" rules, so
  each Speak call used to show an approval prompt.
- **Fallback lines.** When a session shows a permission request, an AskUserQuestion, or a
  plan approval (ExitPlanMode), and that session has not had a non-`info` Speak call accepted
  since its current turn started, GPUI itself says a fixed line: "Permission needed", "Question
  waiting" or "Plan ready". Each interaction id is announced at most once. An `info` heads-up
  does not count, so a later prompt in the same turn is still announced.
- Settings › Voice (desktop only, hidden on the phone like Browser). Stored as one
  GPUI-only object `gpuiVoice` in `gpui_settings.json`, a file Electron never rewrites
  (SETTINGS.md "GPUI-only preferences file"):
  - **Let agents speak** (`enabled`, default off).
  - **One default voice.** The pinned English Phonon model's default voice is always used;
    there is no voice selector. On reading preferences, normalize any legacy or unknown voice
    id to the model's default. Persist that normalized value at the next ordinary settings save,
    not as a separate migration write. This includes ids from the retired Kokoro voice list.
  - **Speed** (`speed`, 0.5–2.0, default 1.0) and **Volume** (`volume`, 0–1, default 0.8).
  - **Only when ZCode isn't focused** (`onlyWhenUnfocused`, default off).
  - **Test voice** button (works while Voice is off, to try a voice first) and a status
    line: Not started, Loading, Downloading model n%, Ready, or the error (model download
    failed, model load failed, audio).
- Turning Voice **on** applies to sessions materialized afterwards (new or resumed), because
  the CLI reads runtime preferences when it materializes a session. Turning it **off**
  applies at once: GPUI rejects Speak calls with `disabled`, and fallback lines stop.

## State owners

| State                                                                | Owner                                                                                    |
| -------------------------------------------------------------------- | ---------------------------------------------------------------------------------------- |
| Whether a session's tool list contains `Speak`                       | CLI, from `voiceEnabled` in the session's runtime preferences reply (main sessions only) |
| Voice settings                                                       | `gpui_settings.json` via GPUI `Preferences` (`gpuiVoice` object)                         |
| Speak acceptance, "spoke this turn" flags, announced interaction ids | GPUI `VoiceService` (global, desktop only)                                               |
| Model lifecycle, synthesis, playback queue and audio output          | In-process voice worker, owned and controlled by GPUI `VoiceService`                    |

```mermaid
sequenceDiagram
  participant M as Model
  participant CLI as CLI (Speak tool, VoicePort)
  participant G as GPUI VoiceService
  participant W as In-process voice worker
  Note over CLI,G: session materialization: session/requestRuntimePreferences → {voiceEnabled}
  M->>CLI: Speak {message, kind}
  CLI->>G: interaction/speak {sessionId, message, kind}
  G->>G: gates: enabled? focus? → mark session spoke this turn
  G-->>CLI: {accepted:true} | {accepted:false, reason}
  CLI-->>M: tool result
  G->>W: lazy start / enqueue {text, default voice, speed, volume}
  CLI-->>M: tool result
  W->>W: ensure pinned model is cached; load if needed
  W->>W: synthesize and own audio playback
  W-->>G: loading / downloading / ready / started / spoken / dropped / error
  G->>W: stop → interrupt current playback and drop queued lines
  G->>W: idle timeout → unload model; worker remains available
```

## Protocol

`interaction/speak` (CLI → client reverse request):

- params `{ sessionId: string, message: string (1–300 chars), kind: "attention" | "done" | "planReady" | "info" }`
- result `{ accepted: boolean, reason?: "disabled" | "unfocusedOnly" | "unavailable" }`

The tool output's `reason` adds `"tooSoon"`. The CLI decides it alone; it never goes on the wire.

Hosts without the method answer `-32601`; the CLI maps that, `-32020` (no client) and
 timeouts (5 s) to `{accepted:false, reason:"unavailable"}`. The GPUI phone build and a
 desktop whose in-process voice worker is unavailable answer `unavailable`.

`session/requestRuntimePreferences` result gains an optional `voiceEnabled: boolean`. Only
`true` enables the tool, so Electron and older hosts that omit it never do. The GPUI
desktop sends `true` when it has voice support and the setting is on.

The tool returns once GPUI has accepted the speech, not when playback ends.

**Speak closes a turn (2026-10-27).** When a model response has reply text and its only tool
calls are Speak, the turn ends once the Speak result is recorded, and the CLI sends no
further model request (`turnControl.reason: "speak_closing"`,
`speakClosingStop` in `core/src/runtime/methods/turn-tools.ts`). The tool_use/tool_result pair is still
persisted, so the next turn's history stays valid. The tool instructions tell the model to
write its final reply and call Speak in that same response. A Speak call without reply text,
or alongside any other tool, continues the turn as before, since the model still has to
answer. This removes the extra model round trip that used to follow every closing Speak.

## In-process voice worker

The GPUI desktop uses the `ptts` crate pinned to version `0.8.5` and its Phonon 31M English
Q8 model. The English model's default voice is the initial and migration fallback voice.
There is no Kokoro engine and no `zcode-voice` sidecar process: model inference and playback
run in a worker owned by the desktop process. The worker exclusively owns audio playback; the
UI/service layer sends commands and consumes worker events, and must not open a second audio
output path.

The worker starts lazily when the first accepted line or Test voice request needs it. On
first use, it downloads the pinned model artifact into
`data_root()/voice-models/phonon-31m-en/92741c5b07d085ff840e26fea8ce43110b87852f`,
verifies the download before making it available, and reuses that cached artifact on later
starts. A cached valid artifact is used without a network request. Download/load status and
errors are surfaced in Settings › Voice. Test voice can retry after a failure. Model
initialization and synthesis run off the UI thread.

The pinned runtime is `ptts` 0.8.5 with the `hf` feature only; it uses `xn` for inference
and `rodio` 0.23 for playback (with `cpal` 0.18 compatibility). Model weights, tokenizer and default voice are from the pinned
[Phonon 31M English model card](https://huggingface.co/gradium/phonon-31m-en/blob/92741c5b07d085ff840e26fea8ce43110b87852f/README.md)
and are Apache-2.0. See [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) for the applicable
dependency notices.

The worker maintains a FIFO queue of at most 3 waiting lines; on overflow it drops the oldest
waiting line. `stop` is immediate: interrupt the currently playing line and drop every queued
line, reporting their terminal events. Once the queue and playback are idle for 30 seconds,
unload the model to release its memory; keep the worker command channel available so later
speech can load the cached model again.

Every worker start has a generation identity, and every submitted line has an id. GPUI ignores
events from an obsolete worker generation and events for lines no longer active. This prevents
late `started`, `spoken`, `dropped`, progress, or error events from a stopped/replaced worker
from changing the current status or completing a newer line with a reused id. Stop and worker
shutdown invalidate the prior generation before accepting subsequent events.

The worker reports lifecycle/progress and per-line terminal events to `VoiceService`, which
maps them to the Settings status line. Expected states are Not started, Loading, Downloading
model n%, Ready, and a useful download, model-load, or audio error. An idle unload returns the
status to Not started; the model remains cached.

## Acceptance scenarios

Run these cases with a GPUI desktop build. Use a clean voice-model cache for first-use cases;
use the same cache for subsequent-start cases. Inspect the Settings › Voice status and the
system audio output. Unless the case says otherwise, enable Voice, set speed to 1.0 and volume
to 0.8, and use a short test sentence.

1. **First-use download and playback.** With an empty model cache and network available, click
   Test voice. Status progresses through Loading and Downloading model, then Ready; the default
   English voice plays the sentence once. Confirm the downloaded pinned Phonon 31M English Q8
   artifact is in the voice-model cache.
2. **Cached start.** Restart GPUI with the valid cached artifact, click Test voice, and verify
   it reaches Ready and speaks without making a model-download request.
3. **Default voice and settings controls.** Set speed to 1.5 and volume to 0.4, then click
   Test voice. Verify the default English voice is used, speech is faster, and output is
   quieter. Restore defaults and verify Voice off still permits Test voice.
4. **Legacy/unknown voice normalization.** Put a legacy or unknown voice id in
   `gpuiVoice.voice`, then launch GPUI. The runtime uses the model's default English voice.
   Reading does not write settings; the next ordinary settings save persists the normalized
   default id.
5. **Speak and preserved gates.** With Voice enabled and the window focused, a main-session
   Speak call plays once and returns accepted. With Voice disabled, the call returns `disabled`
   and fallback announcements stop. With `onlyWhenUnfocused` enabled and the window focused,
   it returns `unfocusedOnly` and no audio plays. Subagents have no Speak tool; an Electron or
   phone host has no voice tool/engine.
6. **Fallback and interaction deduplication.** With Voice enabled, enter plan approval without
   a non-info Speak in the turn: hear "Plan ready" once. Repeat the same interaction id and
   verify it is not repeated. In a separate turn, call non-info Speak first and then enter
   plan approval: no fallback line plays. Verify permission and question fallbacks use their
   fixed lines and each interaction id is announced at most once.
7. **Info cadence.** In one long task, call Speak with `kind: "info"` alongside a work call.
   Verify the line plays and work continues. Call another info Speak before three qualifying
   non-Speak work steps; it returns `tooSoon` and is silent. After three such steps, an info
   Speak is accepted. A `done` Speak is not rate-limited.
8. **Stop interrupts and clears the queue.** Speak a long sentence, enqueue two more, then
   invoke stop. Verify current audio is interrupted, both waiting lines are dropped, and no
   queued line begins afterward. Submit a new line and verify it plays normally.
9. **Idle unload and reuse.** Play a line and wait 30 seconds with no more speech. Verify the
   model unloads and status returns to Not started while the cached model remains. Submit a new
   line; verify the model reloads from cache and playback succeeds.
10. **Stale events.** Start speech, stop it, then cause a delayed event from the stopped worker
    generation (for example, in the worker event test harness). Verify it cannot change the
    current status or mark a subsequent line complete. Confirm the new line's own events still
    update status and completion.
11. **Download/load/audio failures.** With network unavailable and an empty cache, Test voice
    shows a download error and subsequent Speak is unavailable. With an invalid cached model,
    it reports a model-load error. With audio output unavailable, it reports an audio error.
    Restore the condition and verify retry succeeds without restarting the app.
12. **Phone-originated turn.** Start a turn from the phone while attached to the desktop. The
    PC plays the accepted line; the phone remains silent.
13. **Speak closes a turn.** Have the model return reply text plus only a closing `done` Speak.
    Verify the tool result is persisted and the turn closes without another model request.
    Verify a Speak without reply text, or alongside another tool, continues as before.
