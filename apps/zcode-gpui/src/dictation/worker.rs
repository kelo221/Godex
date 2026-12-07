//! One dictation on its own thread (DICTATION.md "Event order"): create a Hex
//! stream, follow its events, pump mic audio, then finish or cancel it.

use super::hex_api::{self, Endpoint, HexError, StreamRef};
use super::transcript::{StreamEvent, Transcript, parse_sse_line};
use crate::shared::i18n::label;
use futures::channel::mpsc::UnboundedSender;
use std::io::BufRead;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

const SEND_EVERY: Duration = Duration::from_millis(200);
/// Hex ends a stream after 10 s without audio or a heartbeat.
const HEARTBEAT_EVERY: Duration = Duration::from_secs(3);
/// Hex takes at most 256 KiB per audio request (f32le = 4 bytes a sample).
const MAX_SAMPLES_PER_POST: usize = 256 * 1024 / 4;
const CREATE_BODY: &[u8] = br#"{"sampleFormat":"f32le","sampleRate":16000}"#;

#[derive(Debug, PartialEq)]
pub(crate) enum Command {
    Stop,
    Cancel,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Update {
    /// The transcript so far, while recording.
    Live(String),
    /// The mic is released and Hex is finishing the last window.
    Transcribing,
    Final(String),
    Cancelled,
    Failed(String),
}

/// Dropping the handle cancels the dictation.
pub(crate) struct Handle {
    commands: Sender<Command>,
}

impl Handle {
    pub(crate) fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
    }

    pub(crate) fn cancel(&self) {
        let _ = self.commands.send(Command::Cancel);
    }
}

#[cfg(test)]
pub(crate) fn test_handle() -> (Handle, Receiver<Command>) {
    let (commands, inbox) = std::sync::mpsc::channel();
    (Handle { commands }, inbox)
}

pub(crate) fn spawn(updates: UnboundedSender<Update>) -> Handle {
    let (commands, inbox) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("gcode-dictation".into())
        .spawn({
            let updates = updates.clone();
            move || {
                let last = run(&inbox, &updates).unwrap_or_else(Update::Failed);
                let _ = updates.unbounded_send(last);
            }
        });
    if let Err(error) = spawned {
        let _ = updates.unbounded_send(Update::Failed(error.to_string()));
    }
    Handle { commands }
}

struct Session {
    endpoint: Endpoint,
    stream: StreamRef,
}

impl Session {
    fn post(
        &self,
        action: &str,
        content_type: &str,
        body: &[u8],
    ) -> Result<serde_json::Value, HexError> {
        let path = format!("/streams/{}/{action}", self.stream.id);
        self.endpoint
            .call("POST", &path, Some(&self.stream), content_type, body)
    }

    fn audio(&self, samples: &[f32]) -> Result<(), HexError> {
        for piece in samples.chunks(MAX_SAMPLES_PER_POST) {
            let bytes: Vec<u8> = piece.iter().flat_map(|s| s.to_le_bytes()).collect();
            self.post("audio", "application/octet-stream", &bytes)?;
        }
        Ok(())
    }

    fn cancel(&self) {
        let _ = self.post("cancel", "", &[]);
    }
}

fn create_on(endpoint: Endpoint) -> Result<Session, HexError> {
    let reply = endpoint.call("POST", "/streams", None, "application/json", CREATE_BODY)?;
    let id = reply.get("id").and_then(|v| v.as_u64());
    let owner = reply.get("ownerToken").and_then(|v| v.as_str());
    match (id, owner) {
        (Some(id), Some(owner)) => Ok(Session {
            endpoint,
            stream: StreamRef {
                id,
                owner: owner.to_string(),
            },
        }),
        _ => Err(HexError::Transport("bad create reply".into())),
    }
}

fn create() -> Result<Session, HexError> {
    match create_on(hex_api::read_endpoint()?) {
        // Hex rotates its token on restart; read the discovery file once more.
        Err(HexError::Unauthorized) => create_on(hex_api::read_endpoint()?),
        other => other,
    }
}

fn follow_events(session: &Session, updates: UnboundedSender<Update>) -> Result<(), HexError> {
    let reader = session.endpoint.events(&session.stream)?;
    std::thread::Builder::new()
        .name("gcode-dictation-events".into())
        .spawn(move || {
            let mut transcript = Transcript::default();
            for line in reader.lines() {
                let Ok(line) = line else { break };
                match parse_sse_line(&line) {
                    Some(StreamEvent::Ended) => break,
                    Some(event)
                        if transcript.apply(&event)
                            && updates
                                .unbounded_send(Update::Live(transcript.text()))
                                .is_err() =>
                    {
                        break;
                    }
                    _ => {}
                }
            }
        })
        .map(|_| ())
        .map_err(|e| HexError::Transport(e.to_string()))
}

fn run(inbox: &Receiver<Command>, updates: &UnboundedSender<Update>) -> Result<Update, String> {
    let session = create().map_err(|e| e.message())?;
    let result = follow_events(&session, updates.clone())
        .map_err(|e| e.message())
        .and_then(|()| pump(&session, inbox, updates));
    if result.is_err() {
        session.cancel();
    }
    result
}

/// The Hex half of a dictation without the mic: streams `samples` in 200 ms
/// pieces and returns the final text (for `worker_tests.rs`).
#[cfg(test)]
pub(crate) fn live_session_round_trip(
    samples: &[f32],
    updates: UnboundedSender<Update>,
) -> Result<String, String> {
    let session = create().map_err(|e| e.message())?;
    follow_events(&session, updates).map_err(|e| e.message())?;
    for piece in samples.chunks(3200) {
        session.audio(piece).map_err(|e| e.message())?;
        std::thread::sleep(SEND_EVERY);
    }
    let reply = session.post("finish", "", &[]).map_err(|e| e.message())?;
    // Let the event thread read the tail before the caller drains updates.
    std::thread::sleep(Duration::from_millis(300));
    Ok(reply["text"].as_str().unwrap_or("").to_string())
}

pub(crate) fn silent_mic_message(device: &str) -> String {
    format!(
        "{} ({device})",
        label(
            "The microphone sent only silence. Check that it's plugged in and unmuted, and that the OS lets desktop apps use it",
            "麦克风只传来了静音。请检查它是否已连接、未静音，并确认系统允许桌面应用使用麦克风",
        )
    )
}

fn drain(audio: &Receiver<Vec<f32>>) -> Vec<f32> {
    audio.try_iter().flatten().collect()
}

fn pump(
    session: &Session,
    inbox: &Receiver<Command>,
    updates: &UnboundedSender<Update>,
) -> Result<Update, String> {
    let (audio_tx, audio) = std::sync::mpsc::channel();
    let mut mic = Some(super::capture::start(audio_tx).map_err(|reason| {
        format!(
            "{} {reason}",
            label("Microphone unavailable:", "麦克风不可用：")
        )
    })?);
    let device = mic.as_ref().map(|m| m.device.clone()).unwrap_or_default();
    let mut heard = false;
    let mut last_post = Instant::now();
    loop {
        match inbox.recv_timeout(SEND_EVERY) {
            Err(RecvTimeoutError::Timeout) => {
                let samples = drain(&audio);
                heard |= samples.iter().any(|s| *s != 0.0);
                if !samples.is_empty() {
                    session.audio(&samples).map_err(|e| e.message())?;
                    last_post = Instant::now();
                } else if last_post.elapsed() >= HEARTBEAT_EVERY {
                    session
                        .post("heartbeat", "", &[])
                        .map_err(|e| e.message())?;
                    last_post = Instant::now();
                }
            }
            Ok(Command::Stop) => {
                // Release the mic first; the last chunks are already queued.
                drop(mic.take());
                let rest = drain(&audio);
                heard |= rest.iter().any(|s| *s != 0.0);
                if !heard {
                    // All-zero audio isn't a quiet room (that still has noise): the
                    // device is unplugged, muted or blocked by the OS. Say so instead
                    // of inserting nothing as if Hex misheard.
                    return Err(silent_mic_message(&device));
                }
                let _ = updates.unbounded_send(Update::Transcribing);
                session.audio(&rest).map_err(|e| e.message())?;
                let reply = session.post("finish", "", &[]).map_err(|e| e.message())?;
                let text = reply.get("text").and_then(|v| v.as_str()).unwrap_or("");
                return Ok(Update::Final(text.to_string()));
            }
            Ok(Command::Cancel) | Err(RecvTimeoutError::Disconnected) => {
                drop(mic.take());
                session.cancel();
                return Ok(Update::Cancelled);
            }
        }
    }
}
