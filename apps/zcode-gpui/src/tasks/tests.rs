use super::*;
use serde_json::json;

fn step(text: &str, status: &str) -> Step {
    Step {
        step: text.into(),
        status: serde_json::from_value(json!(status)).unwrap(),
    }
}
fn plan(steps: Vec<Step>) -> Update {
    Update {
        steps,
        ..Default::default()
    }
}

#[test]
fn retry_reorder_removal_and_manual_edits_are_stable() {
    let mut b = Board::default();
    let p = plan(vec![step("Build", "inProgress"), step("Test", "pending")]);
    b.update(&p);
    b.update(&p);
    assert_eq!(b.items.len(), 2);
    let build = b.items[0].id.clone();
    let test = b.items[1].id.clone();
    b.edit(Action::Edit(build.clone(), "Build signed app".into()));
    b.edit(Action::Remove(test));
    b.edit(Action::Add("Review".into()));
    let review = b.items[1].id.clone();
    b.edit(Action::Move(review.clone(), -1));
    b.edit(Action::Toggle(review));
    b.edit(Action::TogglePanel);
    b.update(&p);
    assert_eq!(b.items.len(), 2);
    assert_eq!(b.items[1].text, "Build signed app");
    assert!(b.items[0].done && !b.collapsed);
    b.update(&plan(vec![step("Build", "completed")]));
    assert!(b.items[1].done);
    b.update(&p);
    assert!(b.items[1].done);
    b.edit(Action::Toggle(build));
    b.update(&plan(vec![step("Build", "completed")]));
    assert!(!b.items[1].done);
}

#[test]
fn child_progress_is_owned_and_an_idle_turn_is_not_completion() {
    let mut b = Board::default();
    b.update(&plan(vec![step("Keep me", "pending")]));
    let mut child = plan(vec![step("Keep me", "inProgress")]);
    child.child = Some(("child-a".into(), "Explorer".into()));
    b.update(&child);
    child.steps[0] = step("Keep me", "completed");
    b.update(&child);
    b.update(&Update {
        ended: true,
        ..Default::default()
    });
    assert_eq!(b.items.len(), 2);
    assert_eq!(b.items[1].owner.as_deref(), Some("Explorer"));
    assert!(b.needs_review && b.items[1].done && !b.items[0].done);
    let mut payload = json!({"text":"continue"});
    b.attach(&mut payload);
    b.attach(&mut payload);
    assert_eq!(payload["text"], "continue");
    assert_eq!(payload["genUiContext"].as_array().unwrap().len(), 1);
    let text = payload["genUiContext"][0]["state"].to_string();
    assert_eq!(text.matches("Keep me").count(), 1);
    assert!(!text.contains("Explorer"));
}

#[test]
fn rehydrate_tasks_by_workspace_and_thread() {
    let temp = tempfile::tempdir().unwrap();
    let key = Key::new("one", "thread");
    let mut b = Board::default();
    b.edit(Action::Add("Keep this".into()));
    b.edit(Action::TogglePanel);
    b.update(&plan(vec![step("Build", "completed")]));
    save(temp.path(), &key, &b).unwrap();
    let mut restored = load(temp.path(), &key).unwrap();
    assert_eq!(restored.items, b.items);
    assert_eq!(restored.collapsed, b.collapsed);
    restored.update(&plan(vec![step("Build", "pending")]));
    assert!(restored.items[1].done);
    for other in [Key::new("two", "thread"), Key::new("one", "other")] {
        assert!(load(temp.path(), &other).unwrap().items.is_empty())
    }
    assert!(
        fs::read_dir(temp.path()).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("thread"))
    );
}

#[test]
fn closing_the_writer_flushes_the_latest_edit_even_if_the_view_closed() {
    let temp = tempfile::tempdir().unwrap();
    let key = Key::new("workspace", "thread");
    let writer = storage::Writer::new(temp.path().to_owned()).unwrap();
    let mut board = Board::default();
    board.edit(Action::Add("Review".into()));
    drop(writer.enqueue(key.clone(), board.clone()));
    board.edit(Action::Add("Test".into()));
    drop(writer.enqueue(key.clone(), board.clone()));
    drop(writer);
    assert_eq!(load(temp.path(), &key).unwrap(), board);
}

#[test]
fn native_plans_are_correlated_before_becoming_tasks() {
    let event = json!({"method":"turn/plan/updated","params":{"threadId":"thread","turnId":"turn","plan":[{"step":"Build","status":"inProgress"}]}});
    let mut b = Board::default();
    for (thread, turn) in [("wrong", "turn"), ("thread", "old")] {
        assert!(godex_codex_bridge::PlanUpdate::for_turn(&event, thread, turn).is_none());
    }
    let native = godex_codex_bridge::PlanUpdate::for_turn(&event, "thread", "turn").unwrap();
    b.update(&plan(native.plan));
    assert!(b.items[0].active);
    assert_eq!(b.items[0].text, "Build");
}

#[test]
fn reminder_is_bounded_and_only_for_open_items() {
    let mut b = Board::default();
    for i in 0..50 {
        b.edit(Action::Add(format!("Task {i} {}", "🦀".repeat(900))));
    }
    let mut payload = json!({"text":"review"});
    b.attach(&mut payload);
    let state = &payload["genUiContext"][0]["state"];
    assert!(state.to_string().len() <= 16 * 1024);
    assert_eq!(state["openCount"], 50);
    assert!(state["remaining"].as_array().unwrap().len() < 50);
    b.items.iter_mut().for_each(|i| i.done = true);
    let mut payload = json!({"text":"done"});
    b.attach(&mut payload);
    assert!(payload.get("genUiContext").is_none());
}

#[test]
fn completion_is_provisional_until_the_board_accepts_real_checks() {
    let mut b = Board::default();
    b.update(&Update {
        verification: true,
        steps: vec![step("First", "completed"), step("Second", "inProgress")],
        ..Default::default()
    });
    assert!(b.verification && b.items[0].awaiting && !b.items[0].done);
    let mut proof = std::collections::BTreeMap::new();
    proof.insert(b.items[0].id.clone(), "Checked first".to_owned());
    assert!(!b.verify(&proof));
    assert!(!b.items[0].done);
    proof.insert(b.items[1].id.clone(), "Checked second".to_owned());
    assert!(!b.verify(&proof));
    b.update(&plan(vec![step("Second", "completed")]));
    assert!(b.verify(&proof));
    assert!(b.items.iter().all(|t| t.done && t.proof.is_some()));
    b.edit(Action::Edit(b.items[0].id.clone(), "Different".into()));
    assert!(!b.items[0].done && b.items[0].proof.is_none());
    let old: Board = serde_json::from_value(
        json!({"items":[],"collapsed":true,"needs_review":false,"removed":[],"updated_at":0}),
    )
    .unwrap();
    assert!(!old.verification);
}

#[test]
fn review_progress_tracks_board_edits_and_pending_checks() {
    let mut b = Board::default();
    assert!(b.review_plan().is_none());
    b.update(&Update {
        verification: true,
        ..plan(vec![
            step("Build", "completed"),
            step("Check", "inProgress"),
            step("Ship", "pending"),
        ])
    });
    let view = b.review_plan().unwrap();
    assert_eq!(view.completed_count(), 0);
    assert_eq!(view.items[0].status, "needs_check");
    assert_eq!(view.items[1].status, "inProgress");
    assert_eq!(view.items[2].status, "pending");
    b.edit(Action::Toggle(b.items[2].id.clone()));
    assert_eq!(b.review_plan().unwrap().completed_count(), 1);
}
