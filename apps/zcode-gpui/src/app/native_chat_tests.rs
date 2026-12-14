use super::*;
use crate::app::test_support::RUNTIME_TEST_LOCK;
use gpui::TestApp;

#[test]
fn agy_and_codex_with_the_same_id_never_share_history_or_switch_on_signout() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        s.native.test_catalog();
        s.native.agy.models = vec![("neon-high".into(), "Neon (High)".into())];
        assert!(s.choose_agy("neon-high"));
        let ws = s.workspaces[0].key.clone();
        let mut sid = agy_id("pending");
        let run = Uuid::now_v7();
        let (stop, _) = oneshot::channel();
        s.begin_native(&ws, &sid, "Question", run, stop, cx);
        s.native_event(&mut sid, run, TextEvent::Started("real".into()), cx);
        s.finish_native(&sid, run, true, cx);
        assert_eq!(sid, agy_id("real"));
        assert!(!s.choose_codex("alpha"));
        assert!(s.uses_agy());
        s.active = None;
        assert!(s.choose_codex("alpha"));
        let mut codex = local("pending");
        let (stop, _) = oneshot::channel();
        s.begin_native(&ws, &codex, "Second", run, stop, cx);
        s.native_event(&mut codex, run, TextEvent::Started("real".into()), cx);
        s.native_event(&mut codex, run, TextEvent::Delegating {model:"neon-high".into(),task:"Review".into()}, cx);
        assert!(matches!(&s.conversations[&codex].rows[&2],Row::Subagent{status,subagent_type,..} if status=="running" && subagent_type.contains("neon-high")));
        s.native_event(&mut codex, run, TextEvent::DelegateFinished(true), cx);
        s.finish_native(&codex,run,true,cx);
        assert!(matches!(&s.conversations[&codex].rows[&2],Row::Subagent{status,..} if status=="completed"));
        assert!(!s.choose_agy("neon-high"));
        assert_eq!(codex, local("real"));
        s.active = Some(sid.clone());
        s.native_account_changed(false, cx);
        assert_eq!(s.active.as_ref(), Some(&sid));
        assert!(s.uses_agy());
        assert!(s.conversations.contains_key(&sid));
        assert!(!s.conversations.contains_key(&codex));
        assert_eq!(
            s.native_threads.entries[&sid].remote.as_deref(),
            Some("real")
        );
    });
}

#[test]
fn native_sends_never_reach_legacy_or_drop_the_draft_when_unavailable() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        s.native.enabled = true;
        s.active_workspace = Some(s.workspaces[0].key.clone());
        assert!(s.native_chat());
        s.composer.update(cx, |c, _| c.set_text("keep this"));
        s.submit_composer(cx);
        assert_eq!(s.composer.read(cx).text(), "keep this");
        assert!(!s.errors.is_empty());
        s.native.test_catalog();
        assert!(!s.send_native("/unsupported write", cx));
        assert!(s.workspaces[0].pending.is_empty());
        s.active = Some("legacy".into());
        s.draft = false;
        assert!(!s.native_chat());
        s.phone_client.enabled = true;
        s.active = None;
        assert!(!s.native_chat());
    });
}

#[test]
fn plan_switch_retains_scoped_regular_access_without_carrying_it_into_new_chats() {
    use godex_codex_bridge::ChatMode;
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        s.native.test_catalog();
        let ws = s.workspaces[0].key.clone();
        s.active_workspace = Some(ws.clone());
        assert_eq!(s.native_request_mode(), ChatMode::Ask);
        s.set_native_mode(false, ChatMode::AutoReview, cx);
        assert_eq!(s.native_request_mode(), ChatMode::AutoReview);
        s.set_native_mode(false, ChatMode::FullAccess, cx);
        s.navigation_generation += 1;
        assert_eq!(s.native_request_mode(), ChatMode::Ask);
        s.set_native_mode(false, ChatMode::FullAccess, cx);
        s.take_native_draft_mode(&ws, &agy_id("new"));
        assert_eq!(s.native_request_mode(), ChatMode::Ask);
        s.set_native_mode(false, ChatMode::FullAccess, cx);
        assert_eq!(s.native_request_mode(), ChatMode::FullAccess);
        assert!(s.send_native("/plan", cx));
        assert_eq!(s.native_request_mode(), ChatMode::Plan);
        assert!(s.active.is_none());
        let (stop, _) = oneshot::channel();
        let run = Uuid::now_v7();
        let mut sid = local("pending");
        s.begin_native(&ws, &sid, "Question", run, stop, cx);
        s.native_event(&mut sid, run, TextEvent::Started("real".into()), cx);
        s.finish_native(&sid, run, true, cx);
        assert_eq!(s.native_mode(), (true, ChatMode::FullAccess));
        s.active = None;
        assert_eq!(s.native_mode(), (true, ChatMode::Ask));
        s.active = Some(sid);
        assert_eq!(s.native_mode(), (true, ChatMode::FullAccess));
        s.set_native_mode(false, s.native_mode().1, cx);
        assert_eq!(s.native_request_mode(), ChatMode::FullAccess);
        s.native_account_changed(false, cx);
        assert_eq!(s.native_mode(), (false, ChatMode::Ask));
    });
}

#[test]
fn admitted_turn_streams_to_the_originating_thread_and_signout_forgets_it() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state,|s,cx|{
        s.native.test_catalog();
        let ws=s.workspaces[0].key.clone();
        let mut sid=local("pending");
        let run=Uuid::now_v7();
        let (stop,_)=tokio::sync::oneshot::channel();
        s.begin_native(&ws,&sid,"Question",run,stop,cx);
        s.active=Some("legacy".into());
        s.native_event(&mut sid,run,TextEvent::Started("real".into()),cx);
        assert_eq!(sid,local("real"));
        s.native_event(&mut sid,Uuid::now_v7(),TextEvent::Delta("stale".into()),cx);
        s.native_event(&mut sid,run,TextEvent::Delta("Answer".into()),cx);
        s.native_event(&mut sid,run,TextEvent::Boundary,cx);
        s.native_event(&mut sid,run,TextEvent::Delta("# Plan".into()),cx);
        s.native_event(&mut sid,run,TextEvent::Plan(vec![godex_codex_bridge::PlanStep{step:"Check".into(),status:godex_codex_bridge::StepStatus::Pending}]),cx);
        s.finish_native(&sid,run,true,cx);
        assert_eq!(s.active.as_deref(),Some("legacy"));
        let c=&s.conversations[&sid];
        assert!(!c.phase_running());
        assert!(matches!(&c.rows[&3],Row::AssistantText{text,..} if text=="# Plan"));
        assert!(matches!(&c.rows[&2],Row::AssistantText{text,state,..} if text=="Answer" && state=="complete"));
        s.active=Some(sid.clone());
        assert!(s.task_board().unwrap().needs_review);
        s.native_account_changed(false,cx);
        assert!(s.active.is_none());
        assert!(!s.conversations.contains_key(&sid));
    });
}

#[test]
fn busy_native_input_tracks_admission_reversal_and_draft_recovery() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        s.native.test_catalog();
        let ws = s.workspaces[0].key.clone();
        let mut sid = local("pending");
        let run = Uuid::now_v7();
        let (stop, _) = oneshot::channel();
        s.begin_native(&ws, &sid, "Question", run, stop, cx);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        s.native_threads.entries.get_mut(&sid).unwrap().followups.tx = Some(tx);
        s.composer.update(cx, |c, _| c.set_text("steer me"));
        s.submit_composer(cx);
        let first = rx.try_recv().unwrap();
        assert!(!first.queue);
        s.native_event(&mut sid, run, TextEvent::Started("real".into()), cx);
        s.native_event(&mut sid, run, TextEvent::Accepted(first.id), cx);
        assert!(
            matches!(&s.conversations[&sid].rows[&2], Row::UserInput{text,..} if text=="steer me")
        );
        s.composer.update(cx, |c, _| c.set_text("queued"));
        s.submit_composer_with_trigger(crate::composer::delivery::SubmitTrigger::ModifiedEnter, cx);
        assert!(rx.try_recv().unwrap().queue);
        assert!(s.native_pending().is_some());
        s.composer.update(cx, |c, _| c.set_text("draft"));
        s.native_event(&mut sid, run, TextEvent::Stopped, cx);
        s.finish_native(&sid, run, true, cx);
        assert_eq!(s.composer.read(cx).text(), "queued\n\ndraft");
        assert!(s.native_pending().is_none());
        assert!(s.workspaces[0].pending.is_empty());
    });
}

#[test]
fn explorer_requires_exact_saved_provider_model_and_effort() {
    use godex_codex_bridge::ExplorerProfile;
    use serde_json::json;
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, _| {
        s.native.test_catalog();
        let id = "gemini-4-hydrogen-low";
        assert!(s.native.agy.models.is_empty());
        let saved = |provider, model, level| {
            json!({"builtInModelSelectionOverrides":{
                "Explore":{"providerId":provider,"modelId":model,"options":{"reasoningLevel":level}}
            }})
        };
        let catalog = s.native.explorer_catalog();
        let agy = saved("antigravity", "gemini-4-hydrogen", "low");
        assert_eq!(
            catalog.resolve(&agy),
            Some(ExplorerProfile::Antigravity(id.into()))
        );
        assert!(catalog.resolve(&json!({})).is_none());
        assert!(
            catalog
                .resolve(&saved("antigravity", "gemini-4-hydrogen", ""))
                .is_none()
        );
        assert!(catalog.resolve(&saved("other", "alpha", "low")).is_none());
        assert!(
            catalog
                .resolve(&saved("codex", "alpha", "medium"))
                .is_none()
        );
        assert_eq!(
            catalog.resolve(&saved("codex", "alpha", "high")),
            Some(ExplorerProfile::Codex {
                model: "alpha".into(),
                effort: "high".into()
            })
        );
        s.native.agy.busy = true;
        let dispatch::Route::Codex {
            explorer: Some(cold),
            ..
        } = s.native_route().unwrap()
        else {
            panic!("Direct chat refresh must not disable Explore");
        };
        assert_eq!(
            cold.resolve(&agy),
            Some(ExplorerProfile::Antigravity(id.into()))
        );
        assert!(s.native_route().is_ok());
        assert!(s.native.agy.selected.is_none());
    });
}

#[test]
#[ignore = "uses signed-in Godex, a live Luna turn and audible desktop speech"]
fn live_luna_fff_and_speech() {
    live_desktop(false, false);
}
#[test]
#[ignore = "uses authenticated Luna, local agy quota and the packaged workflow backend"]
fn live_luna_desktop_tools() {
    live_desktop(true, false);
}
#[test]
#[ignore = "uses signed-in Godex and a real Luna review in a temporary directory"]
fn live_luna_task_verification() {
    live_desktop(false, true);
}
fn live_desktop(extended: bool, verification: bool) {
    // 避免批量 --include-ignored 在未明确选择此测试时使用账号配额或播放语音。
    if !std::env::args().any(|arg| arg == "--exact") {
        return;
    }
    use crate::app::{
        native_models::Selection,
        settings_godex::{Preview, Summary},
    };
    use crate::shared::{
        preferences::Preferences, settings::AppSettings, voice_settings::VoiceSettings,
    };
    use crate::voice::{VoiceService, VoiceStatus};
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = tempfile::tempdir().unwrap();
    let settings = tempfile::tempdir().unwrap();
    let marker = Uuid::now_v7().simple().to_string();
    std::fs::write(
        fixture.path().join("amber_sample.rs"),
        format!("// fixture_marker = {marker}"),
    )
    .unwrap();
    if extended {
        std::fs::write(fixture.path().join("bad.json"), "{").unwrap();
        let dir = fixture.path().join(".zcode/workflows");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("amber.dwf.ts"),
            format!("/* zcode-workflow\ndescription: Check {marker}\n*/\nreturn 1;"),
        )
        .unwrap();
    }
    let catalog = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let mut srv = server().await.unwrap();
            srv.account().await.unwrap();
            let data = srv.catalog().await.unwrap();
            srv.shutdown().await.unwrap();
            data
        });
    let mut app = TestApp::with_text_system_and_assets(
        Arc::new(gpui::NoopTextSystem::new()),
        Arc::new(ely_gpui_component::Assets),
    );
    app.update(|cx| {
        ely_gpui_component::init(cx);
        Preferences::install_at(
            AppSettings {
                gpui_voice: Some(VoiceSettings {
                    enabled: true,
                    volume: 0.35,
                    ..Default::default()
                }),
                ..Default::default()
            },
            settings.path().join("settings.json"),
            Arc::new(|| false),
            cx,
        );
    });
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state,|s,cx|{
        s.native.enabled=true;
        s.native.account=Preview::Ready(Summary::SignedIn{plan:String::new(),models:Some(Selection::new(catalog)),limits:None});
        assert!(s.choose_codex("gpt-6-luna"));
        assert!(s.native.select_effort("low"));
        s.voice=Some(VoiceService::new());
        if extended {
            let bundle=std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist/Godex").canonicalize().unwrap();
            let launch=crate::backend::compiled_backend::launch_in(&bundle).unwrap();
            s.workspaces[0]=crate::backend::workspace::WorkspaceHandle::new(fixture.path().to_owned(),vec![launch]);
        }
        s.workspaces[0].path=fixture.path().to_owned();
        s.workspaces[0].key=fixture.path().to_string_lossy().into_owned();
        s.active_workspace=Some(s.workspaces[0].key.clone());
        s.set_native_mode(true,godex_codex_bridge::ChatMode::Ask,cx);
        if verification{
            s.set_native_mode(false,godex_codex_bridge::ChatMode::Ask,cx);
            assert!(s.send_native("In this disposable workspace, use the right-panel checklist to plan two tasks. First locate the amber Rust sample using FindFiles, then extract the exact fixture_marker value using SearchCode. Track progress, verify both tasks against those tool results, then report the filename and exact marker. No shell, no speech, no edits.",cx));
        } else if extended {
            s.set_native_mode(false,godex_codex_bridge::ChatMode::Ask,cx);
            assert!(s.send_native("Test the desktop tools in this temporary workspace. Use only these tools. Call ListModels, AntigravityUsage, Diagnostics for bad.json, ListSessions, then ReadSession on this temporary chat using its returned id, RenameSession to Desktop verification, ListSavedWorkflows scope project , GetSavedWorkflow and ListWorkflowRuns both with scope project name amber. Then TodoWrite one item Verify amber status completed, TodoRead and TodoVerify using the actual workflow lookup. Create a reminder with ReminderCreate delaySeconds 600 title Test message Check, ReminderList, then ReminderUpdate its title to Edited and ReminderDelete it. Do each once even if another fails. Report the exact token from the amber workflow description and error count from bad.json, and any failures. Do not speak or run scripts.",cx));
        } else {assert!(s.send_native("Test only the three desktop tools. Call FindFiles with query amber, then SearchCode with query fixture_marker. Then call Speak once with kind done and message 'Voice and search test complete.' Do not use any other tool or repeat a failed call. In your written reply include the filename and exact marker value from the search, or say what failed.",cx));}
    });
    let deadline = Instant::now() + Duration::from_secs(150);
    loop {
        app.run_until_parked();
        if extended || verification {
            app.advance_clock(Duration::from_millis(25));
        }
        let ready = app.read_entity(&state, |s, _| {
            let voice = s.voice.as_ref().unwrap();
            assert!(
                !matches!(voice.status, VoiceStatus::Failed { .. }),
                "{:?}",
                voice.status
            );
            !s.conversations.values().any(|c| c.phase_running()) && voice.test_idle()
        });
        if ready {
            break;
        }
        assert!(Instant::now() < deadline, "Live turn timed out");
        std::thread::sleep(Duration::from_millis(25));
    }
    app.read_entity(&state, |s, _| {
        let c = s.active_conversation().unwrap();
        let mut answer = String::new();
        let mut tools = std::collections::BTreeSet::new();
        for row in c.rows.values() {
            match row {
                Row::ToolCall {
                    tool_name, status, ..
                } => {
                    println!("{tool_name}: {status}");
                    if status == "success" {
                        tools.insert(tool_name.as_str());
                    }
                }
                Row::AssistantText { text, .. } => answer.push_str(text),
                _ => {}
            }
        }
        if verification {
            let board = s.task_board().unwrap();
            println!(
                "verified {} of {} tasks, marker={}",
                board.items.iter().filter(|t| t.proof.is_some()).count(),
                board.items.len(),
                answer.contains(&marker)
            );
            for name in ["FindFiles", "SearchCode", "TodoRead", "TodoVerify"] {
                assert!(tools.contains(name), "{name}");
            }
            assert!(
                board.items.len() >= 2 && board.items.iter().all(|t| t.done && t.proof.is_some())
            );
            assert!(!board.needs_review && answer.contains(&marker));
            assert_eq!(c.phase, "completedSuccess");
            return;
        }
        if extended {
            println!("marker={}", answer.contains(&marker));
            assert_eq!(
                tools,
                std::collections::BTreeSet::from([
                    "ListModels",
                    "AntigravityUsage",
                    "Diagnostics",
                    "ListSessions",
                    "ReadSession",
                    "RenameSession",
                    "ListSavedWorkflows",
                    "GetSavedWorkflow",
                    "ListWorkflowRuns",
                    "TodoWrite",
                    "TodoRead",
                    "TodoVerify",
                    "ReminderCreate",
                    "ReminderUpdate",
                    "ReminderList",
                    "ReminderDelete"
                ])
            );
            assert!(answer.contains(&marker));
            assert!(
                s.task_board()
                    .unwrap()
                    .items
                    .iter()
                    .any(|t| t.text == "Verify amber")
            );
            assert!(s.native_threads.reminders.values().all(Vec::is_empty));
            return;
        }
        let status = &s.voice.as_ref().unwrap().status;
        println!(
            "Voice worker {status:?}, file={}, marker={}",
            answer.contains("amber_sample.rs"),
            answer.contains(&marker)
        );
        assert_eq!(
            tools,
            std::collections::BTreeSet::from(["FindFiles", "SearchCode", "Speak"])
        );
        assert!(answer.contains("amber_sample.rs") && answer.contains(&marker));
        assert_eq!(*status, VoiceStatus::Ready);
    });
}

#[test]
fn desktop_catalog_is_unique_and_todos_validate_before_writing() {
    let names = capabilities::catalog()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(names.len(), capabilities::catalog().len());
    for name in [
        "TodoRead",
        "TodoWrite",
        "ListModels",
        "AntigravityUsage",
        "ListSessions",
        "ReminderList",
    ] {
        assert!(names.contains(name), "{name}");
    }
    assert!(capabilities::steps(&json!({"todos":[{"content":"one","status":"pending"},{"content":"","status":"completed"}]})).is_err());
    assert!(capabilities::steps(&json!({"todos":[{"content":"one","status":"invalid"}]})).is_err());
}

#[test]
fn desktop_reminder_fires_once_with_updated_text() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    let mut sid = local("pending");
    app.update_entity(&state, |s, cx| {
        s.native.test_catalog();
        let ws = s.workspaces[0].key.clone();
        let run = Uuid::now_v7();
        let (stop, _) = oneshot::channel();
        s.begin_native(&ws, &sid, "Test", run, stop, cx);
        s.native_event(&mut sid, run, TextEvent::Started("real".into()), cx);
        let mut invoke = |name: &str, args: serde_json::Value| {
            let (reply, mut rx) = oneshot::channel();
            s.schedule_tool(
                &sid,
                godex_codex_bridge::DesktopCall {
                    subagents: json!([]),
                    key: name.into(),
                    name: name.into(),
                    args,
                    workspace: s.workspaces[0].path.clone(),
                    reply,
                },
                cx,
            );
            let (ok, text) = rx.try_recv().unwrap();
            assert!(ok, "{text}");
            serde_json::from_str::<serde_json::Value>(&text).unwrap()
        };
        let row = invoke(
            "ReminderCreate",
            json!({"title":"First","message":"check","delaySeconds":1}),
        );
        invoke(
            "ReminderUpdate",
            json!({"id":row["reminder"]["id"],"title":"Updated"}),
        );
    });
    app.run_until_parked();
    app.advance_clock(std::time::Duration::from_secs(2));
    app.run_until_parked();
    app.read_entity(&state, |s, _| {
        assert!(s.native_threads.reminders[&sid].is_empty());
        assert_eq!(
            s.conversations[&sid]
                .rows
                .values()
                .filter(|row| matches!(row,Row::AssistantText{text,..} if text.contains("Updated")))
                .count(),
            1
        );
    });
}

#[test]
fn rejected_final_review_keeps_tasks_open_and_recovers_queue() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        s.native.test_catalog();
        let ws = s.workspaces[0].key.clone();
        let mut sid = local("pending");
        let run = Uuid::now_v7();
        let (stop, _) = oneshot::channel();
        s.begin_native(&ws, &sid, "Test", run, stop, cx);
        s.native_event(&mut sid, run, TextEvent::Started("real".into()), cx);
        s.native_event(
            &mut sid,
            run,
            TextEvent::Plan(vec![godex_codex_bridge::PlanStep {
                step: "Verify".into(),
                status: godex_codex_bridge::StepStatus::Completed,
            }]),
            cx,
        );
        s.native_threads
            .entries
            .get_mut(&sid)
            .unwrap()
            .followups
            .drafts
            .insert(1, (true, "Next request".into()));
        let board = s.task_board().unwrap();
        assert!(board.verification && board.items[0].awaiting && !board.items[0].done);
        for retry in [false, true] {
            let (reply, mut rx) = oneshot::channel();
            let call = godex_codex_bridge::DesktopCall {
                subagents: json!([]),
                name: "__review".into(),
                key: "turn".into(),
                args: json!({"retry":retry}),
                workspace: s.workspaces[0].path.clone(),
                reply,
            };
            s.native_event(&mut sid, run, TextEvent::Desktop(call), cx);
            assert!(!rx.try_recv().unwrap().0);
        }
        s.finish_native(&sid, run, true, cx);
        assert_eq!(s.conversations[&sid].phase, "interrupted");
        assert!(s.task_board().unwrap().needs_review);
        assert_eq!(s.composer.read(cx).text().to_string(), "Next request");
    });
}

#[test]
#[ignore = "one paid Luna Low parent and one Hydrogen Low explorer, explicit opt-in only"]
fn live_luna_low_hydrogen_low() {
    if !std::env::args().any(|arg| arg == "--exact")
        || std::env::var("GODEX_LIVE_EXPLORER").as_deref() != Ok("one")
    {
        return;
    }
    use godex_codex_bridge::{ChatMode, ExplorerProfile};
    let fixture = tempfile::tempdir().unwrap();
    let bundle = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug/codex");
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        let native = crate::app::native_models::NativeModels::default();
        let profile = native.explorer_catalog().saved().await.and_then(|s|s.0).expect("Missing saved Explore profile");
        assert_eq!(profile, ExplorerProfile::Antigravity("gemini-4-hydrogen-low".into()));
        let mut srv = Server::start(&bundle, &crate::app::settings_godex::data_dir().unwrap()).await.unwrap();
        srv.account().await.unwrap();
        srv.limit_to_one_explorer();
        srv.set_explorer(profile);
        let req = TextTurn {
            mode: ChatMode::Plan, workspace: fixture.path().into(), thread: None,
            model: "gpt-6-luna".into(), effort: Some("low".into()), context: None,
            text: "Routing check. Call godex_explorer exactly once with this exact task: 'Report your own model name and reasoning level if known. Use no tools. Answer in one line.' Return the child response verbatim. No other tasks, no retries. If unavailable, report failure.".into(),
        };
        let (_tx, stop) = oneshot::channel();
        let mut started = 0;
        let mut completed = 0;
        let mut answer = String::new();
        let result = tokio::time::timeout(std::time::Duration::from_secs(90),
            srv.text_turn(req, |event| match event {
                TextEvent::Exploring { model, task, .. } => {
                    println!("Explorer {model}, task {task}");
                    assert_eq!(model, "Antigravity · gemini-4-hydrogen-low");
                    started += 1;
                }
                TextEvent::Explored { ok, .. } => { assert!(ok); completed += 1; }
                TextEvent::Question(_) => panic!("Unexpected approval"),
                TextEvent::Delta(text) => answer.push_str(&text),
                _ => (),
            },stop)).await;
        println!("Parent response {answer}");
        let _ = srv.shutdown().await;
        result.unwrap().unwrap();
        assert_eq!((started,completed),(1,1));
    });
}

#[test]
#[ignore = "reads the locally saved Explore profile, no model requests"]
fn cold_start_saved_explorer_without_opening_settings() {
    let Ok(expected) = std::env::var("GODEX_HANDSHAKE_VARIANT") else {
        return;
    };
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    let catalog = app.update_entity(&state, |s, _| {
        s.native.test_catalog();
        assert!(s.native.agy.models.is_empty());
        match s.native_route().unwrap() {
            dispatch::Route::Codex {
                explorer: Some(catalog),
                ..
            } => catalog,
            _ => panic!("Missing Explore route"),
        }
    });
    let (selected, named) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(catalog.saved())
        .unwrap();
    if let Ok(name) = std::env::var("GODEX_HANDSHAKE_PROFILE") {
        assert_eq!(
            named[&name].route,
            godex_codex_bridge::ExplorerProfile::Antigravity(
                std::env::var("GODEX_HANDSHAKE_PROFILE_MODEL").unwrap()
            )
        );
    }
    assert_eq!(
        selected,
        Some(godex_codex_bridge::ExplorerProfile::Antigravity(expected))
    );
}

#[test]
fn native_proposal_survives_the_final_reply_and_stale_actions_cannot_approve() {
    use godex_codex_bridge::ChatMode;
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s,cx| {
        s.native.test_catalog();
        let ws=s.workspaces[0].key.clone();
        s.active_workspace=Some(ws.clone());
        s.set_native_mode(true,ChatMode::AutoReview,cx);
        let mut sid=local("pending");
        let run=Uuid::now_v7();
        let (stop,_)=oneshot::channel();
        s.begin_native(&ws,&sid,"Plan this",run,stop,cx);
        s.native_event(&mut sid,run,TextEvent::Started("real".into()),cx);
        for (text,complete) in [("draft",false),("Final proposal",true)] {
            s.native_event(&mut sid,run,TextEvent::Proposal{id:"p".into(),text:text.into(),complete},cx);
        }
        s.native_event(&mut sid,run,TextEvent::Delta("Separate answer".into()),cx);
        assert!(s.proposal_target(2).is_none());
        s.finish_native(&sid,run,true,cx);
        let c=&s.conversations[&sid];
        assert!(matches!(&c.rows[&1],Row::UserInput{created_at:Some(_),..}));
        assert!(matches!(&c.rows[&2],Row::AssistantText{text,created_at:Some(_),..} if text=="Final proposal"));
        assert!(matches!(&c.rows[&3],Row::AssistantText{text,..} if text=="Separate answer"));
        let target=s.proposal_target(2).unwrap();
        s.navigation_generation+=1;
        s.decide_proposal(&target,true,cx);
        assert_eq!(s.native_request_mode(),ChatMode::Plan);
        let target=s.proposal_target(2).unwrap();
        s.decide_proposal(&target,false,cx);
        assert!(s.proposal_target(2).is_none());
        assert_eq!(s.native_request_mode(),ChatMode::Plan);
    });
}

#[test]
fn model_catalog_distinguishes_models_from_registered_agents() {
    let (ok, text) = capabilities::model_result(
        vec![json!({"id":"luna"})],
        vec![("neon-low".into(), "Neon".into())],
        json!([]),
    );
    assert!(ok);
    let list: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(list["agy"][0]["id"], "neon-low");
    assert_eq!(list["chatgpt"][0]["id"], "luna");
    assert_eq!(list["namedSubagentInvocation"], false);
    assert!(!capabilities::model_result(vec![], vec![], json!([])).0);
}

#[test]
fn command_card_is_updated_in_place() {
    let mut c = ConversationState::default();
    for status in ["running", "success", "success"] {
        history::command(
            &mut c,
            TurnText::Tool {
                key: "command-1".into(),
                name: "Bash".into(),
                args: json!({"command":"git worktree add sample"}),
                status: status.into(),
                output: "Exit code 0".into(),
            },
        );
    }
    assert_eq!(c.rows.len(), 1);
    assert!(
        matches!(&c.rows[&1],Row::ToolCall{status,output_text,..} if status=="success" && output_text.contains("Exit code"))
    );
}

#[test]
fn named_user_profile_respects_saved_effort_and_disabled_id() {
    let c = crate::app::native_models::NativeModels::default().explorer_catalog();
    let md = "---\nname: \"Neon-Review\"\nmodel: antigravity/gemini-4-neon\nthoughtLevel: high\ndescription: read only\npermissionMode: plan\n---\nReview only";
    let (name, p) = c.user_profile(md, &[]).unwrap();
    assert_eq!(name, "Neon-Review");
    assert_eq!(
        p.route,
        godex_codex_bridge::ExplorerProfile::Antigravity("gemini-4-neon-high".into())
    );
    assert_eq!(p.prompt, "Review only");
    assert!(
        c.user_profile(md, &[json!("user:user:neon-review")])
            .is_none()
    );
    assert!(
        c.user_profile(&md.replace("thoughtLevel", "badLevel"), &[])
            .is_none()
    );
}

#[test]
fn native_slash_catalog_works_without_legacy_subscription() {
    use crate::composer::slash::{SlashCommand, SlashSource};
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        s.native.test_catalog();
        let ws = s.workspaces[0].key.clone();
        s.active_workspace = Some(ws.clone());
        s.workspaces[0].started = false;
        s.workspaces[0].inbound = None;
        s.ensure_slash_catalog(false, cx);
        assert!(s.active_slash_query().unwrap().loading);
        assert_eq!(s.active_slash_commands().unwrap()[0].name, "plan");
        let command = SlashCommand {
            name: "take".into(),
            description: "Take issue".into(),
            input_hint: None,
            source: Some(SlashSource::Custom),
        };
        s.native_threads
            .slash
            .get_mut(&ws)
            .unwrap()
            .finish(vec![command.clone()]);
        s.composer.update(cx, |c, _| c.set_text("/ta"));
        let receipt = s.slash_catalog_receipt(cx).unwrap();
        assert!(s.apply_slash_suggestion(&receipt, &command, cx));
        assert_eq!(s.composer.read(cx).text(), "/take ");
        assert_eq!(
            s.native_plan_shortcut("/take 510", cx).unwrap().as_deref(),
            Some("$take 510")
        );
        assert!(s.native_plan_shortcut("/unknown", cx).is_err());
        let next = s.slash_catalog_receipt(cx).unwrap();
        s.navigation_generation += 1;
        assert!(!s.slash_receipt_current(&next, cx));
        assert!(s.workspaces[0].pending.is_empty());
    });
}

#[test]
fn native_audio_rejection_keeps_the_composer_draft() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        s.native.test_catalog();
        s.active_workspace = Some(s.workspaces[0].key.clone());
        let a = crate::composer::attachment::AttachmentRef {
            reference: std::env::temp_dir().join("a.wav").to_string_lossy().into(),
            file_name: "a.wav".into(),
            mime: "audio/wav".into(),
            bytes: 44,
            preview_ref: None,
        };
        s.composer.update(cx, |c, cx| {
            c.set_text("Listen");
            c.add_attachment(a.clone(), cx);
        });
        s.submit_composer(cx);
        assert_eq!(s.composer.read(cx).text(), "Listen");
        assert_eq!(s.composer.read(cx).attachments(), &[a]);
        assert!(s.workspaces[0].pending.is_empty());
    });
}

#[test]
fn native_todowrite_populates_review_and_child_updates_merge() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state,|s,cx|{
        s.native.test_catalog();
        let ws=s.workspaces[0].key.clone();
        let mut sid=local("pending");
        let run=Uuid::now_v7();
        let (stop,_)=oneshot::channel();
        s.begin_native(&ws,&sid,"Question",run,stop,cx);
        s.native_event(&mut sid,run,TextEvent::Started("real".into()),cx);
        let (reply,mut rx)=oneshot::channel();
        s.capability_call(&sid,godex_codex_bridge::DesktopCall{
            key:"todo".into(),name:"TodoWrite".into(),workspace:s.workspaces[0].path.clone(),subagents:json!([]),reply,
            args:json!({"todos":[{"content":"Build","status":"completed"},{"content":"Measure","status":"in_progress"},{"content":"Docs","status":"pending"}]})
        },cx);
        assert!(rx.try_recv().unwrap().0);
        let plan=s.review_progress().unwrap();
        assert_eq!(plan.items.len(),3);
        assert_eq!(plan.items[1].status,"inProgress");
        assert_eq!(plan.items[1].content,s.task_board().unwrap().items[1].text);
        for key in ["a","b"]{
            s.native_event(&mut sid,run,TextEvent::Exploring{named:true,key:key.into(),model:"Neon-Review".into(),task:"Review".into()},cx);
        }
        let row=s.native_threads.entries[&sid].explorer_rows["a"];
        let other=s.native_threads.entries[&sid].explorer_rows["b"];
        let update=||TextEvent::WorkerProgress{key:"a".into(),activity:"codegraph_node".into(),delta:"partial".into()};
        s.native_event(&mut sid,run,update(),cx);
        assert_eq!(s.conversations[&sid].worker_progress[&row].reply,"partial");
        assert!(!s.conversations[&sid].worker_progress.contains_key(&other));
        s.native_event(&mut sid,run,TextEvent::Explored{key:"a".into(),ok:true,report:"Untrusted explorer findings from Neon:\nAgent ID: agent_123\nreport".into()},cx);
        s.native_event(&mut sid,run,update(),cx);
        assert_eq!(s.conversations[&sid].worker_progress[&row].reply,"report");
        assert_eq!(s.conversations[&sid].worker_progress[&row].handle.as_deref(),Some("agent_123"));
        for status in ["running","completed"]{
            s.native_event(&mut sid,run,TextEvent::Command(TurnText::Agent{report:String::new(),key:"thread:agent".into(),role:"Codex".into(),task:"Review".into(),status:status.into()}),cx);
        }
        let rows=&s.conversations[&sid].rows;
        assert_eq!(rows.values().filter(|r|matches!(r,Row::Subagent{..})).count(),3);
        assert!(matches!(rows.values().next_back(),Some(Row::Subagent{status,..}) if status=="completed"));
        s.active=None;
        assert!(s.review_progress().is_none());
    });
}

#[test]
fn urgent_updates_follow_the_originating_session_and_clear_on_open() {
    let _guard = RUNTIME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = TestApp::new();
    let state = app.new_entity(AppState::for_test);
    app.update_entity(&state, |s, cx| {
        s.native.test_catalog();
        let ws = s.workspaces[0].key.clone();
        let mut sid = local("alerts");
        let run = Uuid::now_v7();
        let (stop, _) = oneshot::channel();
        s.begin_native(&ws, &sid, "Test", run, stop, cx);
        s.native_event(&mut sid, run, TextEvent::Started("alerts".into()), cx);
        s.active = None;
        s.native_event(&mut sid, Uuid::now_v7(), TextEvent::Attention, cx);
        assert!(!s.native_threads.entries[&sid].attention);
        s.native_event(&mut sid, run, TextEvent::Attention, cx);
        s.native_event(&mut sid, run, TextEvent::Delta("Check this".into()), cx);
        s.finish_native(&sid, run, true, cx);
        assert!(s.native_threads.entries[&sid].attention);
        assert!(s.conversations[&sid].pending_interactions.is_empty());
        s.select_session(&ws, &sid, cx);
        assert!(!s.native_threads.entries[&sid].attention);
    });
}
