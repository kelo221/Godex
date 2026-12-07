# Dictation: speak into the composer through Hex (GPUI desktop only)

Status: spec for the 2026-11-24 slice. GPUI-only; Electron and the Android build don't have it.

[Hex](https://github.com/anomalyco/hex) (MIT, separately installed) is a local speech-to-text
app. GPUI doesn't bundle a speech model: it records the microphone itself and streams the audio
to the running Hex app over its authenticated loopback API (`docs/streams.md` in the Hex repo,
apiVersion 2, Hex 3.4.0). The transcript appears live while the user talks.

## Product rules

- **Mic button** in the composer's bottom row, right of the attach "+" button. It is shown only
  on desktop, and only while Hex's discovery file exists (`%APPDATA%\hex\local-api.json`,
  `~/.local/share/hex` on Linux, `~/Library/Application Support/hex` on macOS). Presence is
  checked at most every 5 s, so a fresh Hex install shows the button without a restart.
- **Click to start, click again to stop.** While recording, the button is a stop square and a
  strip above the composer shows "Listening…" followed by the live transcript, plus a cancel ✕.
- **Live text stays in the strip, not in the draft.** The composer text is never rewritten while
  the user talks, so typing during dictation is safe. On stop the strip says "Transcribing…";
  when Hex returns the final text it is inserted at the composer caret (replacing a selection),
  with one space added when the character before the caret is not whitespace. Empty results
  insert nothing.
- **Cancel** (✕) discards the audio on both sides (`/streams/{id}/cancel`); nothing is inserted.
- **Model and language** are whatever Hex's dictation has loaded. GPUI never sends `model` or
  `language`, so it can't hit `model-mismatch`, and Hex's own settings stay the one place to
  choose them.
- **Microphone** is the OS default input device. It is opened on start and released on stop,
  cancel or error, never held while idle.
- **Muted microphone (Windows, 2026-11-24).** If the default capture endpoint is muted when a
  dictation starts, GPUI unmutes it (`IAudioEndpointVolume`, on the capture thread) and mutes it
  again when the mic is released (stop, cancel or error). A mic that wasn't muted is never
  touched. If GPUI crashes mid-dictation the mic stays unmuted. A failure to read or change the
  mute state is logged and the dictation goes on with the device as it is. Other platforms
  don't change mute.
- **Errors** end the dictation, release the mic and show one error toast. Mapped codes:
  - Discovery file missing, or connection refused: "Hex isn't running. Start Hex and try again."
  - `401`: the token is re-read from the discovery file once, then the error is shown.
  - `model-not-loaded`: "Hex has no speech model loaded. Dictate once in Hex, then try again."
  - `stream-busy`: "Hex is busy with another dictation."
  - `lease-expired`, `model-changed`, `hex-quitting`, transport errors: the code is shown.
  - No input device or the OS refusing mic access: "Microphone unavailable: <reason>".
  - A recording whose samples were all exactly zero (unplugged jack, muted device, or the OS
    blocking desktop apps; a quiet room still has noise) is cancelled at stop with "The
    microphone sent only silence… (<device name>)" instead of inserting nothing.
- Hex's own global hotkey (Ctrl+Space) and paste are unrelated and keep working.

## State owners

| State                                          | Owner                                                    |
| ---------------------------------------------- | -------------------------------------------------------- |
| Hex port/token                                 | Hex (`local-api.json`); GPUI re-reads it per dictation   |
| Live transcript (segments, current partial)    | `dictation::transcript::Transcript` on the worker thread |
| Dictation phase shown in the UI                | `RootView.dictation` (UI-only; one per window)           |
| Draft text                                     | `Composer` (receives the final text once)                |
| The audio stream and the mic                   | Capture thread (cpal stream is not `Send`)               |

## Event order

```mermaid
sequenceDiagram
    participant UI as RootView (UI thread)
    participant W as worker thread
    participant C as capture thread (cpal)
    participant H as Hex 127.0.0.1
    UI->>W: start
    W->>H: POST /streams {f32le,16000}
    H-->>W: 201 {id, ownerToken}
    W->>H: GET /streams/{id}/events (SSE reader thread)
    W->>C: open default input
    loop every ~200 ms
        C-->>W: 16 kHz mono f32
        W->>H: POST /streams/{id}/audio
        H-->>W: SSE partial / segment
        W-->>UI: Live(text)
    end
    UI->>W: stop
    W->>C: close (mic released)
    W->>H: POST /streams/{id}/audio (rest), POST /finish
    H-->>W: {text}
    W-->>UI: Final(text)
    UI->>UI: Composer.insert_at_caret
```

Cancel follows the same path but posts `/cancel` and sends `Cancelled`. Every worker message
carries the session generation; the UI drops messages from an older generation.

## Acceptance

1. Hex running with a model loaded: click mic, say a sentence, see words appear in the strip
   while talking, click stop, the sentence lands at the caret. The mic indicator in the Windows
   tray goes away after stop.
2. Type in the composer while dictating: the typed text is kept, the final text lands at the
   caret position at the moment of the final result.
3. Cancel: nothing is inserted; Hex shows no stream running (`POST /streams` succeeds right after).
4. Quit Hex while idle: the button stays (the file remains) and a click shows "Hex isn't running".
5. Unit tests: discovery parsing, HTTP response parsing, SSE line parsing, transcript assembly,
   resampling and the space-joining rule.
