//! Read-only Codex v2 input for the memory comparison worker.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path};
use uuid::Uuid;

const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 32 * MAX_FILE_BYTES;
const MAX_ENTRIES: usize = 10_000;

#[derive(Clone, Debug)]
pub(super) struct Source {
    pub id: String,
    pub project: Option<String>,
    pub title: String,
    pub body: String,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(super) fn reject_link(metadata: &fs::Metadata) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions and other reparse points can redirect without being symlinks.
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(invalid("Memory path contains a reparse point"));
        }
    }
    if metadata.is_symlink() {
        return Err(invalid("Memory path contains a symbolic link"));
    }
    Ok(())
}

/// Check from the root down so a missing leaf never hides a linked ancestor.
pub(super) fn check_dir(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() || path.components().any(|c| c == Component::ParentDir) {
        return Err(invalid("Invalid memory directory"));
    }
    for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let metadata = dir.symlink_metadata()?;
        reject_link(&metadata)?;
        if !metadata.is_dir() {
            return Err(invalid("Expected a memory directory"));
        }
    }
    Ok(())
}

pub(super) fn read_body(path: &Path, remaining: &mut u64, max_bytes: u64) -> io::Result<String> {
    let metadata = path.symlink_metadata()?;
    reject_link(&metadata)?;
    if !metadata.is_file() {
        return Err(invalid("Expected a regular memory file"));
    }
    let limit = max_bytes.min(*remaining);
    if metadata.len() > limit {
        return Err(invalid("Memory input exceeds the size limit"));
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    reject_link(&file.metadata()?)?;
    let mut body = String::new();
    let bytes = file.take(limit + 1).read_to_string(&mut body)? as u64;
    if bytes > limit {
        return Err(invalid("Memory input exceeds the size limit"));
    }
    *remaining -= bytes;
    Ok(body)
}

// Codex memories/write/src/storage.rs puts these fields before a blank line.
// The Markdown itself may mention other thread IDs and working directories.
fn summary_header(body: &str) -> io::Result<(String, Option<String>)> {
    let malformed = || invalid("Malformed Codex rollout summary");
    let mut lines = body.trim_start_matches('\u{feff}').lines();
    let id = lines
        .next()
        .and_then(|line| line.strip_prefix("thread_id:"))
        .and_then(|value| Uuid::try_parse(value.trim()).ok())
        .ok_or_else(malformed)?;
    let mut cwd = None;
    for line in lines.by_ref() {
        if line.trim().is_empty() {
            break;
        }
        let (key, value) = line.split_once(':').ok_or_else(malformed)?;
        match key.trim() {
            "thread_id" => return Err(malformed()),
            "cwd" if cwd.is_some() || value.trim().is_empty() => return Err(malformed()),
            "cwd" => cwd = Some(value.trim().to_owned()),
            _ => {}
        }
    }
    if cwd.is_none() || !lines.any(|line| !line.trim().is_empty()) {
        return Err(malformed());
    }
    Ok((format!("thread:{id}"), cwd))
}

pub(super) fn scan(home: &Path) -> io::Result<Vec<Source>> {
    let root = home.join("memories_v2");
    check_dir(&root)?;
    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    let mut remaining = MAX_TOTAL_BYTES;
    let mut entries = 0;
    for (folder, summary) in [
        ("rollout_summaries", true),
        ("extensions/ad_hoc/notes", false),
    ] {
        let dir = root.join(folder);
        match check_dir(&dir) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        }
        for entry in fs::read_dir(dir)? {
            entries += 1;
            if entries > MAX_ENTRIES {
                return Err(invalid("Too many memory directory entries"));
            }
            let path = entry?.path();
            if path.extension().is_none_or(|ext| ext != "md") {
                continue;
            }
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or_else(|| invalid("Invalid memory filename"))?;
            let body = read_body(&path, &mut remaining, MAX_FILE_BYTES)?;
            let (id, project) = if summary {
                summary_header(&body)?
            } else {
                (format!("note:{title}.md"), None)
            };
            if !seen.insert(id.clone()) {
                return Err(invalid("Duplicate Codex memory identity"));
            }
            sources.push(Source {
                id,
                project,
                title: title.to_owned(),
                body,
            });
        }
    }
    sources.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    Ok(sources)
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
