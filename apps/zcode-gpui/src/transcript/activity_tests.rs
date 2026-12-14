use super::*;
use crate::shared::i18n::Locale;
use crate::transcript::activity;

#[test]
fn preview_counts_actions_without_repeating_raw_arguments() {
    let rows = [
        tool(1, "Read", "success"),
        thinking(2, ""),
        tool(3, "mcp__tools__Read", "success"),
        tool(4, "SearchCode", "success"),
        tool(5, "Bash", "success"),
        tool(6, "Edit", "success"),
        text(7, "Next step."),
        tool(8, "Bash", "success"),
    ];
    assert_eq!(
        activity::summary(rows.iter(), Locale::EnUs),
        "2 reads · 1 search · 1 command · 1 edit"
    );
    assert_eq!(
        activity::summary(rows.iter(), Locale::ZhCn),
        "读取 2 次 · 搜索 1 次 · 命令 1 次 · 编辑 1 次"
    );
    assert_eq!(activity::padding(&rows[0]), 4.);
    assert_eq!(activity::padding(&rows[6]), 12.);
}

#[test]
fn only_routine_success_is_folded() {
    for status in [
        "running",
        "inputStreaming",
        "pendingApproval",
        "error",
        "cancelled",
        "unknown",
    ] {
        assert_eq!(
            activity::kind(&tool(1, "Bash", status)),
            Kind::Keep,
            "{status}"
        );
    }
    for name in [
        "AskUserQuestion",
        "ExitPlanMode",
        "TodoWrite",
        "Speak",
        "Agent",
        "Task",
        "CreateWorkflow",
        "codemode",
        "mcp__x__AskUserQuestion",
        "unknown",
    ] {
        assert_eq!(
            activity::kind(&tool(1, name, "success")),
            Kind::Keep,
            "{name}"
        );
    }
    let mut image = tool(1, "Read", "success");
    if let Row::ToolCall { display, .. } = &mut image {
        *display = Some(serde_json::json!({"media":[{"mimeType":"image/png"}]}));
    }
    assert_eq!(activity::kind(&image), Kind::Keep);
    if let Row::ToolCall {
        display,
        input_text,
        ..
    } = &mut image
    {
        *display = None;
        *input_text = serde_json::json!({
            "file_path": std::env::temp_dir().join("preview.png"),
        })
        .to_string();
    }
    assert_eq!(activity::kind(&image), Kind::Keep);
    for row in [
        header(1, "completedSuccess"),
        text(2, "Hello"),
        thinking(3, "Working"),
        Row::from_value(&serde_json::json!({"kind":"userInput","rowId":4,"text":"Next"})),
        Row::from_value(&serde_json::json!({"kind":"subagent","rowId":5,"status":"failed"})),
    ] {
        assert_eq!(activity::kind(&row), Kind::Keep);
    }
}

#[test]
fn preview_build_keeps_phone_grouping_when_using_the_phone_client() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_app, mut window) = open_with_rows(vec![tool(1, "Bash", "running")]);
    window.update(|v, _, cx| {
        assert_eq!(v.fold_place(0, cx), Place::Show);
        v.state.update(cx, |s, _| s.phone_client.enabled = true);
        assert!(matches!(
            v.fold_place(0, cx),
            Place::Leader(Summary {
                count: 1,
                running: 1,
                ..
            })
        ));
    });
}

#[test]
fn disclosure_is_scoped_to_the_conversation_even_when_row_numbers_match() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_app, mut window) = open_with_rows(vec![tool(1, "Read", "success")]);
    window.update(|v, _, cx| {
        v.expanded_folds.insert(1);
        v.expanded_tools.insert(1);
        v.state.update(cx, |state, _| {
            let mut child = ConversationState::default();
            child.rows.insert(1, tool(1, "Bash", "success"));
            state.conversations.insert("child".into(), child);
            state.viewing_child = Some("child".into());
        });
        v.sync_list(1, 1, cx);
        assert_eq!(v.last_session.as_deref(), Some("child"));
        assert!(v.expanded_folds.is_empty());
        assert!(v.expanded_tools.is_empty());
    });
}

#[test]
fn preview_keeps_live_and_failed_commands_visible_and_recomputes_after_completion() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut app, mut window) = open_with_rows(vec![
        tool(1, "Read", "success"),
        tool(2, "Bash", "running"),
        tool(3, "Grep", "success"),
        tool(4, "Bash", "error"),
        tool(5, "Bash", "pendingApproval"),
    ]);
    window.read(|v, cx| {
        assert_eq!(v.fold_place(1, cx), Place::Show);
        assert_eq!(v.fold_place(3, cx), Place::Show);
        assert_eq!(v.fold_place(4, cx), Place::Show);
    });
    let targets = app.read(|cx| cx.global::<TestTargets>().0.clone());
    assert!(targets.contains_key("noise-fold-3"));
    window.simulate_click(targets["noise-fold-1"].center(), MouseButton::Left);
    window.update(|v, _, cx| {
        v.state.update(cx, |state, cx| {
            state
                .conversations
                .get_mut("s")
                .unwrap()
                .rows
                .insert(2, tool(2, "Bash", "success"));
            cx.notify();
        });
        cx.notify();
    });
    app.update(|cx| cx.global_mut::<TestTargets>().0.clear());
    window.draw();
    window.read(|v, cx| {
        assert!(v.expanded_folds.contains(&1));
        assert!(matches!(
            v.fold_place(0, cx),
            Place::Leader(Summary { count: 3, .. })
        ));
        assert_eq!(v.fold_place(2, cx), Place::Member { leader: 0 });
    });
    assert!(!app.read(|cx| cx.global::<TestTargets>().0.contains_key("noise-fold-3")));
}
