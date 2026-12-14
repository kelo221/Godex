//! One-way import into a Godex-owned Codex v2 extension. Run only on an IO worker.
use sha2::{Digest, Sha256};
use source::{check_dir, read_body, reject_link};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

mod source;
#[cfg(test)]
mod tests;

#[cfg(test)]
const NOTES: &str = "memories_v2/extensions/ad_hoc/notes";
const EXTENSION: &str = "memories_v2/extensions/godex_import";
const INSTRUCTIONS: &str = include_str!("instructions.md");
const STARTUP: &str = "check-memory-on-startup";
const MAX_RESOURCE: u64 = 1024 * 1024 + 512;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Status {
    Imported,
    #[default]
    Missing,
    Updated,
    Conflict,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Entry {
    pub title: String,
    pub project: Option<String>,
    pub status: Status,
    pub source: String,
    pub local: Option<String>,
    pub(crate) key: String,
    pub(crate) previous: Option<String>,
    pub(crate) summary: bool,
}

pub(crate) struct Paths {
    pub source: PathBuf,
    pub data: PathBuf,
}

fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn invalid() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        "Invalid Codex memory profile or resource",
    )
}

fn exists_dir(path: &Path) -> io::Result<bool> {
    match check_dir(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn ensure(path: &Path) -> io::Result<()> {
    if !exists_dir(path)? {
        fs::create_dir_all(path)?;
        check_dir(path)?;
    }
    Ok(())
}

fn regular(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(info) => {
            reject_link(&info)?;
            if !info.is_file() {
                return Err(invalid());
            }
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn publish(path: &Path, content: &str, replace: bool) -> io::Result<()> {
    let parent = path.parent().ok_or_else(invalid)?;
    check_dir(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(content.as_bytes())?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    Ok(())
}

fn header(summary: bool, hash: &str) -> String {
    let kind = if summary { "summary" } else { "note" };
    format!("<!-- godex-import-v1 {kind} {hash} -->\n")
}

fn classify(summary: bool, body: &str, raw: &str) -> (Status, String) {
    let Some((_, local)) = raw.split_once('\n') else {
        return (Status::Conflict, raw.into());
    };
    if !raw.starts_with(&header(summary, &digest(local))) {
        return (Status::Conflict, raw.into());
    }
    let status = if body == local {
        Status::Imported
    } else {
        Status::Updated
    };
    (status, local.into())
}

impl Paths {
    fn home(&self) -> PathBuf {
        self.data.join("codex")
    }
    fn resources(&self) -> PathBuf {
        self.home().join(EXTENSION).join("resources")
    }
    fn validate(&self) -> io::Result<()> {
        if !self.source.is_absolute() || !self.data.is_absolute() {
            return Err(invalid());
        }
        let normalize = |path: &Path| {
            if cfg!(windows) {
                PathBuf::from(path.to_string_lossy().to_lowercase())
            } else {
                path.to_owned()
            }
        };
        let src = normalize(&self.source);
        let dst = normalize(&self.data);
        if src.starts_with(&dst) || dst.starts_with(&src) {
            return Err(invalid());
        }
        exists_dir(&self.data)?;
        Ok(())
    }

    pub fn startup(&self) -> io::Result<bool> {
        self.validate()?;
        regular(&self.data.join(STARTUP))
    }

    pub fn set_startup(&self, on: bool) -> io::Result<()> {
        if self.startup()? == on {
            return Ok(());
        }
        let path = self.data.join(STARTUP);
        if on {
            ensure(&self.data)?;
            publish(&path, "1\n", false)
        } else {
            fs::remove_file(path)
        }
    }

    fn destination(&self) -> io::Result<(HashMap<String, String>, HashSet<String>)> {
        let mut files = HashMap::new();
        let mut known = HashSet::new();
        if exists_dir(&self.home().join("memories_v2"))? {
            for native in source::scan(&self.home())? {
                known.insert(digest(&native.body));
            }
        }
        let root = self.resources();
        if exists_dir(&root)? {
            let mut budget = 64 * 1024 * 1024;
            for (n, item) in fs::read_dir(root)?.enumerate() {
                if n >= 10_000 {
                    return Err(invalid());
                }
                let path = item?.path();
                if path.extension().is_none_or(|s| s != "md") {
                    continue;
                }
                let key = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .ok_or_else(invalid)?;
                if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    continue;
                }
                let raw = read_body(&path, &mut budget, MAX_RESOURCE)?;
                if let Some((_, text)) = raw.split_once('\n') {
                    let hash = digest(text);
                    if raw.starts_with(&header(true, &hash))
                        || raw.starts_with(&header(false, &hash))
                    {
                        known.insert(hash);
                    }
                }
                files.insert(key.to_owned(), raw);
            }
        }
        Ok((files, known))
    }

    pub fn check(&self) -> io::Result<Vec<Entry>> {
        self.validate()?;
        let sources = source::scan(&self.source)?;
        let (mut files, known) = self.destination()?;
        Ok(sources
            .into_iter()
            .map(|item| {
                let key = digest(&item.id);
                let summary = item.id.starts_with("thread:");
                let raw = files.remove(&key);
                let previous = raw.as_deref().map(digest);
                let (status, local) = if let Some(raw) = raw {
                    let (s, text) = classify(summary, &item.body, &raw);
                    (s, Some(text))
                } else if known.contains(&digest(&item.body)) {
                    (Status::Imported, None)
                } else {
                    (Status::Missing, None)
                };
                Entry {
                    key,
                    summary,
                    previous,
                    title: item.title,
                    project: item.project,
                    source: item.body,
                    local,
                    status,
                }
            })
            .collect())
    }

    fn lock(&self) -> io::Result<File> {
        ensure(&self.home())?;
        // Match upstream memories/write/src/workspace_lock.rs. Never replace the lock file.
        let path = self.home().join("memories_v2.lock");
        regular(&path)?;
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.try_lock().map_err(io::Error::from)?;
        Ok(file)
    }

    pub fn apply(&self, selected: &[Entry]) -> io::Result<Vec<Entry>> {
        self.validate()?;
        if selected.is_empty()
            || selected.iter().any(|e| {
                e.status == Status::Imported || (selected.len() > 1 && e.status != Status::Missing)
            })
        {
            return Err(invalid());
        }
        let _lock = self.lock()?;
        let current: HashMap<_, _> = self
            .check()?
            .into_iter()
            .map(|e| (e.key.clone(), e))
            .collect();
        if selected.iter().any(|e| current.get(&e.key) != Some(e)) {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "Memory changed since comparison",
            ));
        }
        let root = self.resources();
        ensure(&root)?;
        let instructions = self.home().join(EXTENSION).join("instructions.md");
        if !regular(&instructions)? {
            publish(&instructions, INSTRUCTIONS, false)?;
        } else if read_body(&instructions, &mut 65536, 65536)? != INSTRUCTIONS {
            return Err(invalid());
        }
        let mut written = HashSet::new();
        for entry in selected {
            let hash = digest(&entry.source);
            if !written.insert(hash.clone()) {
                continue;
            }
            let path = root.join(format!("{}.md", entry.key));
            if let Some(previous) = &entry.previous {
                let raw = read_body(&path, &mut { MAX_RESOURCE }, MAX_RESOURCE)?;
                if digest(&raw) != *previous {
                    return Err(io::Error::from(ErrorKind::AlreadyExists));
                }
                if entry.status == Status::Conflict {
                    let backups = self.data.join("memory-backups");
                    ensure(&backups)?;
                    publish(
                        &backups.join(format!("{}-{}.md", entry.key, uuid::Uuid::now_v7())),
                        &raw,
                        false,
                    )?;
                }
            }
            let raw = header(entry.summary, &hash) + &entry.source;
            publish(&path, &raw, entry.previous.is_some())?;
        }
        self.check()
    }
}
