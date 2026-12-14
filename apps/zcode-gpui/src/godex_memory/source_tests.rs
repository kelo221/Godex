use super::*;
use tempfile::tempdir;

const ID: &str = "11111111-2222-7333-8444-555555555555";

fn summary() -> String {
    format!(
        "thread_id: {ID}\r\nupdated_at: 2026-01-01T00:00:00Z\r\nrollout_path: /unused.jsonl\r\ncwd: C:\\test project\r\ngit_branch: main\r\n\r\n# Example\r\ncwd: ignored\r\n"
    )
}

#[test]
fn absent_root_is_distinct_from_empty_memory() -> io::Result<()> {
    let home = tempdir()?;
    assert_eq!(
        scan(home.path()).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    fs::create_dir(home.path().join("memories_v2"))?;
    assert!(scan(home.path())?.is_empty());
    Ok(())
}

#[test]
fn only_reads_direct_notes_and_summaries_and_preserves_original_bytes() -> io::Result<()> {
    let home = tempdir()?;
    let root = home.path().join("memories_v2");
    let notes = root.join("extensions/ad_hoc/notes");
    let summaries = root.join("rollout_summaries");
    fs::create_dir_all(notes.join("nested"))?;
    fs::create_dir_all(&summaries)?;
    fs::write(root.join("memory_summary.md"), [0xff])?;
    fs::write(root.join("raw_memories.md"), [0xff])?;
    fs::write(notes.join("nested/extra.md"), [0xff])?;
    fs::write(summaries.join("other.jsonl"), [0xff])?;
    fs::write(summaries.join("first.md"), summary())?;
    let note = "café\n\ncwd: /not-metadata\n";
    fs::write(notes.join("first.md"), note)?;

    let entries = scan(home.path())?;
    assert_eq!(entries.len(), 2);
    let summary_entry = entries.iter().find(|e| e.project.is_some()).unwrap();
    assert_eq!(summary_entry.id, format!("thread:{ID}"));
    assert_eq!(summary_entry.project.as_deref(), Some(r"C:\test project"));
    assert_eq!(summary_entry.title, "first");
    assert_eq!(summary_entry.body, summary());
    let note_entry = entries.iter().find(|e| e.project.is_none()).unwrap();
    assert_eq!(note_entry.id, "note:first.md");
    assert_eq!(note_entry.body, note);
    Ok(())
}

#[test]
fn rejects_duplicate_threads_and_malformed_headers() -> io::Result<()> {
    let home = tempdir()?;
    let dir = home.path().join("memories_v2/rollout_summaries");
    fs::create_dir_all(&dir)?;
    for bad in [
        "not a summary".to_owned(),
        summary().replace(ID, "../invalid"),
        summary().replace("cwd:", "other:"),
        summary().replace("git_branch:", "cwd:"),
        format!("thread_id: {ID}\ncwd: /work\n\n"),
        format!("thread_id: {ID}\n\ncwd: /not-a-header"),
    ] {
        fs::write(dir.join("one.md"), bad)?;
        assert_eq!(
            scan(home.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    fs::write(dir.join("one.md"), summary())?;
    fs::write(dir.join("two.md"), summary())?;
    assert_eq!(
        scan(home.path()).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    Ok(())
}

#[test]
fn rejects_non_utf8_and_large_notes() -> io::Result<()> {
    let home = tempdir()?;
    let dir = home.path().join("memories_v2/extensions/ad_hoc/notes");
    fs::create_dir_all(&dir)?;
    let path = dir.join("note.md");
    fs::write(&path, [0xff])?;
    assert!(scan(home.path()).is_err());
    fs::File::create(path)?.set_len(MAX_FILE_BYTES + 1)?;
    assert!(scan(home.path()).is_err());
    Ok(())
}

#[test]
fn read_budget_counts_utf8_bytes_and_enforces_both_limits() -> io::Result<()> {
    let home = tempdir()?;
    let path = home.path().join("note.md");
    fs::write(&path, "éé")?;
    let mut remaining = 7;
    assert!(read_body(&path, &mut remaining, 3).is_err());
    assert_eq!(read_body(&path, &mut remaining, 4)?, "éé");
    assert_eq!(remaining, 3);
    assert!(read_body(&path, &mut remaining, 4).is_err());
    Ok(())
}

#[test]
fn rejects_traversal_and_non_directories() -> io::Result<()> {
    let home = tempdir()?;
    fs::create_dir(home.path().join("dir"))?;
    assert!(check_dir(&home.path().join("dir/..")).is_err());
    fs::write(home.path().join("memories_v2"), "file")?;
    assert!(scan(home.path()).is_err());
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn rejects_links_in_ancestors_and_files() -> io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::{symlink as symlink_dir, symlink as symlink_file};
    #[cfg(windows)]
    use std::os::windows::fs::{symlink_dir, symlink_file};

    let home = tempdir()?;
    let root = home.path().join("memories_v2");
    let notes = root.join("extensions/ad_hoc/notes");
    fs::create_dir_all(&notes)?;
    let alias = home.path().join("alias");
    if let Err(error) = symlink_dir(&root, &alias) {
        // Windows without Developer Mode may require SeCreateSymbolicLinkPrivilege.
        if cfg!(windows) && error.raw_os_error() == Some(1314) {
            return Ok(());
        }
        return Err(error);
    }
    assert!(check_dir(&alias.join("extensions/ad_hoc/notes")).is_err());
    fs::write(home.path().join("outside"), "excluded")?;
    symlink_file(home.path().join("outside"), notes.join("linked.md"))?;
    assert!(scan(home.path()).is_err());
    Ok(())
}
