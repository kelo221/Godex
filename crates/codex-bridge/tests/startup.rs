use godex_codex_bridge::{Account, Delegation, Role, Server};
use std::path::Path;

#[tokio::test]
async fn absent_bundle_never_falls_back_to_an_installed_cli() {
    let temp = tempfile::tempdir().unwrap();
    let result = Server::start(temp.path(), temp.path()).await;
    assert!(matches!(result,Err(error) if error.kind()==std::io::ErrorKind::NotFound));
}

#[tokio::test]
async fn relative_directories_are_rejected_before_launch() {
    let temp = tempfile::tempdir().unwrap();
    for (bundle, data) in [(Path::new("."), temp.path()), (temp.path(), Path::new("."))] {
        let error = Server::start(bundle, data).await.err().unwrap();
        assert!(error.to_string().contains("absolute"));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn invalid_unicode_never_falls_back_to_the_default_codex_home() {
    use std::os::unix::ffi::OsStrExt;
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join(std::ffi::OsStr::from_bytes(b"bad\xff"));
    let error = Server::start(temp.path(), &data).await.err().unwrap();
    assert!(error.to_string().contains("home"));
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn linked_home_is_rejected_before_launch() {
    let data = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let link = data.path().join("codex");
    #[cfg(unix)]
    tokio::fs::symlink(other.path(), &link).await.unwrap();
    #[cfg(windows)]
    if let Err(error) = tokio::fs::symlink_dir(other.path(), &link).await {
        // Creating symbolic links on Windows needs developer mode or privilege.
        if error.raw_os_error() == Some(1314) {
            return;
        }
        panic!("{error}");
    }
    let error = Server::start(data.path(), data.path()).await.err().unwrap();
    assert!(error.to_string().contains("home"));
}

#[tokio::test]
#[ignore = "requires bun run build:godex-backend"]
async fn isolated_standalone_discovery() {
    let temp = tempfile::tempdir().unwrap();
    let bundle =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/zcode-gpui/target/debug/codex");
    let mut server = Server::start(&bundle, temp.path()).await.unwrap();
    assert_eq!(server.account().await.unwrap(), Account::SignedOut);
    let catalog = server.catalog().await.unwrap();
    assert!(catalog.models().next().is_some(), "No bundled models");
    assert!(catalog.models().all(|(model, _)| !model.is_empty()));
    server.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "requires bun run build:godex-backend"]
async fn isolated_worker_and_read_only_leaf() {
    let data = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    {
        // 未配置 Windows 沙箱时，上游会把 workspace-write 降为只读。
        // 仅测试目录启用非提权沙箱，生产配置保留用户与管理策略的选择。
        let home = data.path().join("codex");
        tokio::fs::create_dir(&home).await.unwrap();
        tokio::fs::write(
            home.join("config.toml"),
            "[windows]\nsandbox = \"unelevated\"\n",
        )
        .await
        .unwrap();
    }
    let workspace = tempfile::tempdir().unwrap();
    let bundle =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/zcode-gpui/target/debug/codex");
    let mut server = Server::start(&bundle, data.path()).await.unwrap();
    assert_eq!(server.account().await.unwrap(), Account::SignedOut);
    let catalog = server.catalog().await.unwrap();
    let mut options = catalog
        .models()
        .filter_map(|(model, efforts)| efforts.first().map(|effort| (model, effort)));
    let (model, effort) = options.next().expect("No model with reasoning");
    let (leaf_model, leaf_effort) = options
        .next()
        .expect("Second model for independent selection");
    let worker = Delegation::new(Role::Worker, model, effort);
    let explorer = Delegation::new(Role::Explorer, leaf_model, leaf_effort);
    let parent = server
        .start_child(workspace.path(), &worker, false)
        .await
        .unwrap();
    assert_eq!(parent.model, model);
    assert_eq!(parent.effort, *effort);
    assert_eq!(parent.sandbox, "workspaceWrite");
    assert_eq!(parent.approval_policy, "on-request");
    assert!(parent.parent_id.is_none());
    assert!(server.start_leaf(&parent, &worker).await.is_err());
    let leaf = server.start_leaf(&parent, &explorer).await.unwrap();
    assert_ne!(parent.id, leaf.id);
    assert_ne!(parent.model, leaf.model);
    assert_eq!(leaf.parent_id.as_ref(), Some(&parent.id));
    assert_eq!(leaf.workspace, parent.workspace);
    assert_eq!(leaf.model, leaf_model);
    assert_eq!(leaf.effort, *leaf_effort);
    assert_eq!(leaf.sandbox, "readOnly");
    assert_eq!(leaf.approval_policy, "never");
    assert!(server.start_leaf(&leaf, &explorer).await.is_err());
    assert!(server.start_leaf(&leaf, &worker).await.is_err());
    server.shutdown().await.unwrap();
    let mut restarted = Server::start(&bundle, data.path()).await.unwrap();
    assert!(restarted.start_leaf(&parent, &explorer).await.is_err());
    restarted.shutdown().await.unwrap();
}
