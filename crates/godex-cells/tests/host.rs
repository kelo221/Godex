use godex_cells::Cells;
use serde_json::json;
use std::path::Path;

#[tokio::test]
async fn refuses_relative_executables() {
    assert!(Cells::open(Path::new(".")).await.is_err());
}

#[tokio::test]
#[ignore = "requires bun run build:godex-backend"]
async fn real_typescript_tools_and_isolation() {
    let bundle =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/zcode-gpui/target/debug/codex");
    let mut a = Cells::open(&bundle).await.unwrap();
    let mut b = Cells::open(&bundle).await.unwrap();
    let result = a
        .run(
            "const n: number = 6; store('n', n); text(String(await tools.double({ n })));",
            &["double"],
            |name, args| async move {
                assert_eq!(name, "double");
                assert_eq!(args, json!({"n": 6}));
                Some(json!(12))
            },
        )
        .await
        .unwrap();
    assert_eq!(result, ["12"]);
    assert_eq!(
        a.run("text(String(load('n')))", &[], |_, _| async { None })
            .await
            .unwrap(),
        ["6"]
    );
    let globals = r#"
        text(String(load('n') == null));
        text([typeof fetch,typeof process,typeof require,typeof Bun,typeof Deno].join(','));
    "#;
    assert_eq!(
        b.run(globals, &[], |_, _| async { None }).await.unwrap(),
        ["true", "undefined,undefined,undefined,undefined,undefined"]
    );
    assert_eq!(
        a.run(
            "text('before'); yield_control(); text('after')",
            &[],
            |_, _| async { None }
        )
        .await
        .unwrap(),
        ["before", "after"]
    );
    assert!(
        a.run(
            "await tools.restricted({})",
            &["restricted"],
            |_, _| async { None }
        )
        .await
        .is_err()
    );
    assert!(
        a.run("await tools.double({n:1})", &[], |_, _| async {
            panic!("unlisted tool")
        })
        .await
        .is_err()
    );
    assert!(
        b.run("const x: = 3", &[], |_, _| async { None })
            .await
            .is_err()
    );
    // Drop an in-flight broker call. No late callback may reach a subsequent cell.
    let (started, mut ready) = tokio::sync::mpsc::channel(1);
    tokio::select! {
        result = b.run("await tools.pause({})", &["pause"], |_,_| {
            started.try_send(()).unwrap();
            std::future::pending()
        }) => panic!("unexpected completion {result:?}"),
        event = ready.recv()=>assert!(event.is_some()),
    }
    assert!(
        b.run("text('late')", &[], |_, _| async { None })
            .await
            .is_err()
    );
}
