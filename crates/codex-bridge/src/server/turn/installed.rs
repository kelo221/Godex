use super::*;

fn bundle() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/zcode-gpui/target/debug/codex")
}

#[cfg(windows)]
#[tokio::test]
#[ignore = "requires bun run build:godex-backend"]
async fn isolated_windows_sandbox_executes_powershell_reads() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    tokio::fs::write(workspace.path().join("marker.txt"), "godex-sandbox")
        .await
        .unwrap();
    let mut server = Server::start(&bundle(), data.path()).await.unwrap();
    assert_eq!(server.account().await.unwrap(), Account::SignedOut);
    let shell = windows_powershell().await.unwrap();
    assert!(
        !shell
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case("WindowsApps"))
    );
    for policy in [
        json!({"type":"readOnly", "networkAccess":false}),
        json!({"type":"workspaceWrite","networkAccess":false,"writableRoots":[],
            "excludeTmpdirEnvVar":true,"excludeSlashTmp":true}),
    ] {
        let exec = server
            .connection
            .session
            .request(
                "command/exec",
                json!({
                    "command":[shell,"-NoProfile","-NonInteractive","-Command",
                        "Get-Content -LiteralPath marker.txt; if ($env:CODEX_POWERSHELL_PATH -ne (Get-Process -Id $PID).Path) { exit 1 }"],
                    "cwd":dunce::simplified(workspace.path()),"sandboxPolicy":policy
                }),
            )
            .unwrap();
        let reply = server.connection.rpc(exec).await.unwrap();
        assert_eq!(reply["exitCode"], 0, "{policy} {reply}");
        assert_eq!(reply["stdout"].as_str().unwrap().trim(), "godex-sandbox");
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let exec = server.connection.session.request("command/exec",json!({
        "command":[shell,"-NoProfile","-NonInteractive","-Command","./scripts/check-workspace-readonly.ps1"],
        "cwd":root,"sandboxPolicy":{"type":"readOnly","networkAccess":false}
    })).unwrap();
    let reply = server.connection.rpc(exec).await.unwrap();
    assert_eq!(reply["exitCode"], 0, "{reply}");
    assert!(
        reply["stdout"]
            .as_str()
            .unwrap()
            .contains("local tracking refs")
    );
    server.shutdown().await.unwrap();
    // 命令成功并不能证明启用了沙箱。核对独立目录内受限令牌执行器的记录。
    let mut entries = tokio::fs::read_dir(data.path().join("codex/.sandbox"))
        .await
        .unwrap();
    let mut attempts = 0;
    while let Some(entry) = entries.next_entry().await.unwrap() {
        if entry.path().extension().is_some_and(|ext| ext == "log") {
            let log = tokio::fs::read_to_string(entry.path()).await.unwrap();
            attempts += log
                .lines()
                .filter(|s| s.contains("SUCCESS:") && s.contains("marker.txt"))
                .count();
        }
    }
    assert_eq!(attempts, 2);
}

#[tokio::test]
#[ignore = "requires bun run build:godex-backend"]
async fn isolated_signed_out_server_checks_thread_policy_without_submitting_input() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let bundle = bundle();
    let mut server = Server::start(&bundle, data.path()).await.unwrap();
    assert_eq!(server.account().await.unwrap(), Account::SignedOut);
    let catalog = server.catalog().await.unwrap();
    let (model, efforts) = catalog.models().find(|(_, e)| !e.is_empty()).unwrap();
    let mut req = TextTurn {
        mode: ChatMode::Regular,
        workspace: workspace.path().into(),
        thread: None,
        model: model.into(),
        effort: efforts.first().cloned(),
        text: "never submitted".into(),
        context: None,
    };
    let (id, _) = server
        .connection
        .open_text_thread(&req, true)
        .await
        .unwrap();
    assert!(!id.is_empty());
    let read = server
        .connection
        .session
        .request("thread/read", json!({"threadId": id}))
        .unwrap();
    let result = server.connection.rpc(read).await.unwrap();
    assert_eq!(result["thread"]["source"], "appServer");
    assert_eq!(result["thread"]["originator"], "godex");
    // Empty threads may be omitted by the history index until the first turn.
    let list = server
        .connection
        .session
        .request("thread/list", crate::server::history::list_params())
        .unwrap();
    assert!(server.connection.rpc(list).await.unwrap()["data"].is_array());
    for mode in [
        ChatMode::Workspace,
        ChatMode::Plan,
        ChatMode::Ask,
        ChatMode::AutoReview,
        ChatMode::FullAccess,
    ] {
        req.mode = mode;
        server
            .connection
            .open_text_thread(&req, false)
            .await
            .unwrap();
    }
    // 仅写入本地测试历史，空线程没有可恢复的文件。不发送 turn/start。
    let inject = server
        .connection
        .session
        .request(
            "thread/inject_items",
            json!({
                "threadId": id, "items":[{"type":"message","role":"user",
                    "content":[{"type":"input_text","text":"local test fixture"}]}]
            }),
        )
        .unwrap();
    server.connection.rpc(inject).await.unwrap();
    let cwd = dunce::simplified(workspace.path()).to_str().unwrap();
    // 未登录时账户索引为空。直接测试底层恢复协议，账户隔离由模拟测试覆盖。
    for mode in [ChatMode::AutoReview, ChatMode::Ask, ChatMode::Plan] {
        server.shutdown().await.unwrap();
        server = Server::start(&bundle, data.path()).await.unwrap();
        assert_eq!(server.account().await.unwrap(), Account::SignedOut);
        let mut params = json!({"threadId":id, "excludeTurns":true});
        mode.configure(&mut params, cwd);
        let resume = server
            .connection
            .session
            .request("thread/resume", params)
            .unwrap();
        let reply = server.connection.rpc(resume).await.unwrap();
        assert_eq!(reply["thread"]["id"], id);
        assert!(mode.accepts(&reply, cwd), "{mode:?}");
    }
    let (_tx, stop) = tokio::sync::oneshot::channel();
    let error = server
        .text_turn(req, |_| panic!("unexpected admission"), stop)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("sign-in required"));
    server.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "requires bun run build:godex-backend, no model request"]
async fn workspace_slash_skills_refresh_without_a_thread() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let skill = workspace.path().join(".agents/skills/slash-fixture");
    tokio::fs::create_dir_all(&skill).await.unwrap();
    let mut server = Server::start(&bundle(), data.path()).await.unwrap();
    let initial = server
        .workspace_skills(workspace.path(), false)
        .await
        .unwrap();
    assert!(!initial.iter().any(|(name, _)| name == "slash-fixture"));
    tokio::fs::write(
        skill.join("SKILL.md"),
        "---\nname: slash-fixture\ndescription: Check menu refresh\n---\nRead only.",
    )
    .await
    .unwrap();
    let refreshed = server
        .workspace_skills(workspace.path(), true)
        .await
        .unwrap();
    server.shutdown().await.unwrap();
    assert!(refreshed.iter().any(|(name, _)| name == "slash-fixture"));
}
