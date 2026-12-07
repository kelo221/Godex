//! Hex stream events and the live transcript built from them (DICTATION.md).

use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum StreamEvent {
    /// The current window: `stable` is committed, `tentative` may still change.
    Partial { segment: u64, text: String },
    /// A finished window.
    Segment { segment: u64, text: String },
    /// The stream ended (final, error or cancelled); nothing more follows.
    Ended,
}

/// Parses one SSE line; keep-alive comments, blank lines and `ready` yield `None`.
pub(crate) fn parse_sse_line(line: &str) -> Option<StreamEvent> {
    let data = line.strip_prefix("data:")?.trim_start();
    let value: Value = serde_json::from_str(data).ok()?;
    let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or("");
    let segment = value.get("segment").and_then(Value::as_u64).unwrap_or(0);
    match text("type") {
        "partial" => Some(StreamEvent::Partial {
            segment,
            text: format!("{}{}", text("stable"), text("tentative")),
        }),
        "segment" => Some(StreamEvent::Segment {
            segment,
            text: text("text").to_string(),
        }),
        "final" | "error" | "cancelled" => Some(StreamEvent::Ended),
        _ => None,
    }
}

/// Finished segments plus the window being heard now.
#[derive(Debug, Default)]
pub(crate) struct Transcript {
    segments: BTreeMap<u64, String>,
    partial: Option<(u64, String)>,
}

impl Transcript {
    /// Returns true when the visible text changed.
    pub(crate) fn apply(&mut self, event: &StreamEvent) -> bool {
        let before = self.text();
        match event {
            StreamEvent::Partial { segment, text } => {
                self.partial =
                    (!self.segments.contains_key(segment)).then(|| (*segment, text.clone()));
            }
            StreamEvent::Segment { segment, text } => {
                self.segments.insert(*segment, text.clone());
                if self.partial.as_ref().is_some_and(|(s, _)| s == segment) {
                    self.partial = None;
                }
            }
            StreamEvent::Ended => {}
        }
        self.text() != before
    }

    pub(crate) fn text(&self) -> String {
        let parts = self
            .segments
            .values()
            .chain(self.partial.as_ref().map(|(_, text)| text))
            .map(|text| text.trim())
            .filter(|text| !text.is_empty());
        let mut out = String::new();
        for part in parts {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(part);
        }
        out
    }
}

/// The final text as it should be inserted after `before` (the character
/// left of the caret): one space separates it from preceding non-space text.
pub(crate) fn with_separator(before: Option<char>, text: &str) -> String {
    let text = text.trim();
    match before {
        Some(c) if !c.is_whitespace() && !text.is_empty() => format!(" {text}"),
        _ => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_event_lines() {
        assert_eq!(
            parse_sse_line(
                r#"data: {"type":"partial","segment":0,"stable":"Please refact","tentative":"or"}"#
            ),
            Some(StreamEvent::Partial {
                segment: 0,
                text: "Please refactor".into()
            })
        );
        assert_eq!(
            parse_sse_line(
                r#"data: {"type":"segment","segment":1,"startMs":0,"endMs":9,"text":"Hi."}"#
            ),
            Some(StreamEvent::Segment {
                segment: 1,
                text: "Hi.".into()
            })
        );
        assert_eq!(
            parse_sse_line(r#"data: {"type":"final","text":"x","segments":[],"durationMs":1}"#),
            Some(StreamEvent::Ended)
        );
        assert_eq!(parse_sse_line(r#"data: {"type":"ready","id":1}"#), None);
        assert_eq!(parse_sse_line(": keep-alive"), None);
        assert_eq!(parse_sse_line(""), None);
    }

    #[test]
    fn transcript_joins_segments_and_the_live_window() {
        let mut t = Transcript::default();
        assert!(t.apply(&StreamEvent::Partial {
            segment: 0,
            text: "Hello wor".into()
        }));
        assert_eq!(t.text(), "Hello wor");
        assert!(t.apply(&StreamEvent::Segment {
            segment: 0,
            text: "Hello world.".into()
        }));
        // Hex opens the next window with an empty partial.
        assert!(!t.apply(&StreamEvent::Partial {
            segment: 1,
            text: String::new()
        }));
        t.apply(&StreamEvent::Partial {
            segment: 1,
            text: "Next".into(),
        });
        assert_eq!(t.text(), "Hello world. Next");
        // A late partial for a finished window doesn't bring it back.
        t.apply(&StreamEvent::Partial {
            segment: 0,
            text: "Hello".into(),
        });
        assert_eq!(t.text(), "Hello world.");
    }

    #[test]
    fn separator_only_after_non_space_text() {
        assert_eq!(with_separator(None, " Hi "), "Hi");
        assert_eq!(with_separator(Some('\n'), "Hi"), "Hi");
        assert_eq!(with_separator(Some(' '), "Hi"), "Hi");
        assert_eq!(with_separator(Some('.'), "Hi"), " Hi");
        assert_eq!(with_separator(Some('x'), "  "), "");
    }
}
