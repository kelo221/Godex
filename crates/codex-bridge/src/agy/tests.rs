use super::*;
use serde_json::json;

#[test]
fn models_are_explicit_variants_without_inferred_effort_or_fallback() {
    let rows = parse_models(b"WARNING: no default\nalpha-low\tAlpha (Low)\r\nalpha-high\tAlpha (High)\nalpha-low\tdupe\n--foo\tOption\nx\t\n").unwrap();
    assert_eq!(
        rows,
        [
            ("alpha-low".into(), "Alpha (Low)".into()),
            ("alpha-high".into(), "Alpha (High)".into())
        ]
    );
    assert!(parse_models(b"Login required").is_err());
}

#[test]
fn usage_keeps_groups_and_omits_missing_or_invalid_balances() {
    let data = json!({"command":{"name":"usage","data":{"groups":[
        {"name":"Gemini","buckets":[
            {"window":"weekly","remaining_fraction":0.592,"reset_time":"2026-12-19T22:18:05Z"},
            {"window":"5h","remaining_fraction":0.0},
            {"window":"5h","remaining_fraction":-0.1},
            {"window":"weekly"}]},
        {"name":"Claude","buckets":[{"window":"weekly","remaining_fraction":1.0}]}
    ]}}});
    let quota = parse_quota(&serde_json::to_vec(&data).unwrap());
    assert_eq!(quota.len(), 3);
    assert_eq!(
        quota[0],
        (
            "Gemini · weekly".into(),
            59,
            Some("2026-12-19T22:18:05Z".into())
        )
    );
    assert_eq!(quota[1], ("Gemini · 5h".into(), 0, None));
    assert_eq!(quota[2], ("Claude · weekly".into(), 100, None));
    assert!(parse_quota(b"not signed in").is_empty());
}

#[tokio::test]
#[ignore = "requires a local authenticated agy CLI, no prompts"]
async fn installed_agy_catalog_and_usage() {
    let snapshot = discover().await.unwrap();
    assert!(!snapshot.models.is_empty());
    assert!(!snapshot.quota.is_empty());
    println!(
        "{} model variants and {} quota windows",
        snapshot.models.len(),
        snapshot.quota.len()
    );
}

#[cfg(windows)]
#[tokio::test]
async fn catalog_console_stays_hidden_for_child_commands() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleWindow() -> *mut std::ffi::c_void;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsWindowVisible(hwnd: *mut std::ffi::c_void) -> i32;
    }
    let depth = std::env::var("GODEX_TEST_CATALOG_DEPTH").unwrap_or_default();
    if !depth.is_empty() {
        // SAFETY: the OS owns the current process console handle. Neither call retains a pointer.
        unsafe {
            let hwnd = GetConsoleWindow();
            assert!(!hwnd.is_null());
            assert_eq!(IsWindowVisible(hwnd), 0);
        }
        if depth == "2" {
            return;
        }
    }
    let mut probe = Command::new(std::env::current_exe().unwrap());
    if depth.is_empty() {
        hide_query(&mut probe);
    }
    let result = probe
        .env(
            "GODEX_TEST_CATALOG_DEPTH",
            if depth.is_empty() { "1" } else { "2" },
        )
        .args([
            "--exact",
            "agy::tests::catalog_console_stays_hidden_for_child_commands",
            "--nocapture",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
}
