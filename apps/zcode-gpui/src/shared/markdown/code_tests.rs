//! Golden tests for `shared/markdown/code.rs` (kept out-of-line for the 400-line cap).

use super::*;

#[test]
fn highlights_rust_keywords_and_strings() {
    let lines = highlight("fn main() {\n    let s = \"hi\";\n}\n", "rust");
    assert_eq!(lines.len(), 3);
    let flat: String = lines.iter().flatten().map(|s| s.text.as_str()).collect();
    assert!(flat.contains("fn main()"));
    // Chunks split arbitrarily, so assert on variety of colors in the
    // `let s = "hi";` line rather than on one specific span.
    let colors: std::collections::HashSet<u32> = lines[1].iter().map(|s| s.color).collect();
    assert!(
        colors.len() >= 2,
        "expected syntax coloring, got {colors:?}"
    );
}

#[test]
fn nosferatu_colors_rust_and_nested_json_by_role() {
    let palette = crate::shared::theme::active_theme();
    let rust = highlight("fn sample() { let n: i32 = 42; } // dusk", "rust");
    let json = highlight(r#"{"outer":{"key":"value"}}"#, "json");
    for (line, token, expected) in [
        (&rust[0], "fn", palette.warning),
        (&rust[0], "sample", palette.success),
        (&rust[0], "n", palette.foreground),
        (&rust[0], "i32", palette.info),
        (&rust[0], "42", palette.reasoning),
        (&rust[0], "dusk", palette.subtle),
        (&json[0], "outer", palette.brand),
        (&json[0], "key", palette.brand),
        (&json[0], "value", palette.tool),
    ] {
        let span = line.iter().find(|s| s.text.trim() == token).unwrap();
        assert_eq!(
            crate::shared::theme_colors::color(span.color),
            expected,
            "{token}"
        );
    }
}

#[test]
fn typescript_fences_highlight_common_script_syntax() {
    for lang in ["ts", "typescript", "tsx"] {
        let lines = highlight("const port = 3000;", lang);
        assert!(
            lines[0]
                .iter()
                .any(|span| span.color == 0xb2a5bb && span.text == "3000"),
            "{lang}: {lines:?}"
        );
    }
}

#[test]
fn unknown_language_falls_back_to_plain() {
    let lines = highlight("just text\n", "not-a-real-lang");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].len(), 1);
    assert_eq!(lines[0][0].color, crate::shared::theme::TEXT);
    assert_eq!(lines[0][0].text, "just text");
}

#[test]
fn oversized_blocks_skip_highlighting() {
    let big = "x".repeat(130_000);
    let lines = highlight(&big, "rust");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0][0].color, crate::shared::theme::TEXT);
}

#[test]
fn block_text_joins_lines_and_runs_cover_every_byte() {
    let lines = highlight("fn a() {}\n\nlet b = 1;\n", "rust");
    let (text, runs) = code_text(&lines);
    assert_eq!(text, "fn a() {}\n\nlet b = 1;");
    assert_eq!(runs.iter().map(|r| r.len).sum::<usize>(), text.len());
    let (blank, runs) = code_text(&highlight("", "rust"));
    assert_eq!((blank.as_str(), runs.len()), (" ", 1));
}

#[test]
fn empty_code_yields_one_blank_line() {
    let lines = highlight("", "rust");
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0][0].text, "");
}
