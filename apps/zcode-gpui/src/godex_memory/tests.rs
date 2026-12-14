use super::*;
use std::io::ErrorKind;

fn fixture() -> (tempfile::TempDir, Paths) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        source: dir.path().join("source"),
        data: dir.path().join("Godex"),
    };
    fs::create_dir_all(paths.source.join(NOTES)).unwrap();
    fs::write(paths.source.join(NOTES).join("one.md"), "original").unwrap();
    (dir, paths)
}

#[test]
fn checks_are_read_only_import_is_filtered_and_idempotent() {
    let (_dir, paths) = fixture();
    let summaries = paths.source.join("memories_v2/rollout_summaries");
    fs::create_dir_all(&summaries).unwrap();
    let summary = "thread_id: 019a0000-0000-7000-8000-000000000001\nupdated_at: 2026-01-01T10:00:00Z\nrollout_path: sample.jsonl\ncwd: /sample\n\nExample memory\n";
    fs::write(summaries.join("sample.md"), summary).unwrap();
    assert!(!paths.startup().unwrap());
    let report = paths.check().unwrap();
    assert_eq!(report.len(), 2);
    assert!(!paths.data.exists());
    let selected: Vec<_> = report
        .iter()
        .filter(|e| e.project.as_deref() == Some("/sample"))
        .cloned()
        .collect();
    assert_eq!(selected.len(), 1);
    let after = paths.apply(&selected).unwrap();
    assert_eq!(
        after
            .iter()
            .filter(|e| e.status == Status::Imported)
            .count(),
        1
    );
    assert_eq!(
        after.iter().filter(|e| e.status == Status::Missing).count(),
        1
    );
    assert!(paths.apply(&selected).is_err());
    assert_eq!(
        fs::read_to_string(summaries.join("sample.md")).unwrap(),
        summary
    );
    assert_eq!(fs::read_dir(paths.resources()).unwrap().count(), 1);
    assert!(!paths.source.join("memories_v2.lock").exists());
    paths.set_startup(true).unwrap();
    assert!(paths.startup().unwrap());
    paths.set_startup(false).unwrap();
    assert!(!paths.startup().unwrap());
}

#[test]
fn stale_preview_and_edits_require_individual_review() {
    let (_dir, paths) = fixture();
    let selected = paths.check().unwrap();
    let after = paths.apply(&selected).unwrap();
    assert_eq!(after[0].status, Status::Imported);
    let src = paths.source.join(NOTES).join("one.md");
    fs::write(&src, "changed").unwrap();
    let updated = paths.check().unwrap();
    assert_eq!(updated[0].status, Status::Updated);
    let target = fs::read_dir(paths.resources())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&target, "local edit").unwrap();
    assert!(paths.apply(&updated).is_err());
    let conflict = paths.check().unwrap();
    assert_eq!(conflict[0].status, Status::Conflict);
    assert_eq!(conflict[0].local.as_deref(), Some("local edit"));
    let after = paths.apply(&conflict).unwrap();
    assert_eq!(after[0].status, Status::Imported);
    let backup = fs::read_dir(paths.data.join("memory-backups"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(fs::read_to_string(backup).unwrap(), "local edit");
    assert_eq!(fs::read_to_string(&src).unwrap(), "changed");
    fs::write(&src, "next").unwrap();
    let updated = paths.check().unwrap();
    fs::write(&src, "changed again").unwrap();
    assert!(paths.apply(&updated).is_err());
    assert_eq!(
        paths.apply(&paths.check().unwrap()).unwrap()[0].status,
        Status::Imported
    );
    fs::remove_file(src).unwrap();
    assert!(paths.check().unwrap().is_empty());
    assert!(target.exists());
}

#[test]
fn native_workspace_lock_and_profile_isolation_are_enforced() {
    let (_dir, mut paths) = fixture();
    let selected = paths.check().unwrap();
    fs::create_dir_all(paths.home()).unwrap();
    let lock = File::create(paths.home().join("memories_v2.lock")).unwrap();
    lock.try_lock().unwrap();
    assert_eq!(
        paths.apply(&selected).unwrap_err().kind(),
        ErrorKind::WouldBlock
    );
    assert!(!paths.resources().exists());
    paths.data = paths.source.join("nested");
    assert!(paths.apply(&selected).is_err());
    assert!(paths.set_startup(true).is_err());
    assert!(!paths.data.exists());
}

#[test]
fn native_equivalent_notes_and_repeated_bodies_are_not_duplicated() {
    let (_dir, paths) = fixture();
    fs::create_dir_all(paths.home().join(NOTES)).unwrap();
    fs::write(paths.home().join(NOTES).join("already.md"), "original").unwrap();
    assert_eq!(paths.check().unwrap()[0].status, Status::Imported);
    fs::write(paths.source.join(NOTES).join("two.md"), "another").unwrap();
    fs::write(paths.source.join(NOTES).join("three.md"), "another").unwrap();
    let missing: Vec<_> = paths
        .check()
        .unwrap()
        .into_iter()
        .filter(|e| e.status == Status::Missing)
        .collect();
    let after = paths.apply(&missing).unwrap();
    assert!(after.iter().all(|e| e.status == Status::Imported));
    assert_eq!(fs::read_dir(paths.resources()).unwrap().count(), 1);
}
