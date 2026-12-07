//! One-shot `storage-maintenance` CLI process (docs/superpowers/specs/
//! 2026-12-07-storage-retention-and-compaction.md §7): built from the same launch
//! candidate as the workspace backends, so it runs the same CLI version against the
//! same data directory, and read as NDJSON on a plain thread.

use crate::backend::launcher::BackendLaunch;
use serde::Deserialize;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};

/// `storage-maintenance stats` (CLI `StorageStats`); unknown fields are ignored.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct StorageStats {
    pub(crate) db_bytes: u64,
    pub(crate) wal_bytes: u64,
    pub(crate) live_bytes: u64,
    pub(crate) reclaimable_bytes: u64,
    pub(crate) disk_free_bytes: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct RetentionReport {
    pub(crate) status: String,
    pub(crate) reason: Option<String>,
    pub(crate) deleted_task_ids: Vec<String>,
    pub(crate) deleted_tasks: u64,
    pub(crate) deleted_subagents: u64,
    pub(crate) deleted_sessions: u64,
    pub(crate) failed: Vec<Value>,
    pub(crate) file_bytes: u64,
    pub(crate) reclaimable_bytes: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct CompactionReport {
    pub(crate) status: String,
    pub(crate) before_bytes: u64,
    pub(crate) after_bytes: u64,
    pub(crate) required_bytes: Option<u64>,
    pub(crate) disk_free_bytes: Option<u64>,
    /// `insufficient-disk`: which volume is short ("database" or "temp").
    pub(crate) volume: Option<String>,
    pub(crate) message: Option<String>,
    pub(crate) duration_ms: u64,
}

/// What the process reports back to the app.
#[derive(Debug)]
pub(crate) enum JobEvent {
    /// The process started with this pid (a compaction child's marker is already written).
    Spawned(u32),
    /// One parsed stdout line (progress or the final report).
    Line(Value),
    /// The process ended: `Err` carries the CLI's message for a usage/open failure.
    Finished(Result<(), String>),
}

/// The maintenance command for `base`: everything before `app-server` is kept (the bun
/// source entry `main.ts`, or nothing for the compiled backend), then
/// `storage-maintenance <args>`. A launch without `app-server` is not a ZCode CLI we
/// know how to drive, so it is skipped.
pub(crate) fn maintenance_launch(base: &BackendLaunch, args: &[String]) -> Option<BackendLaunch> {
    let at = base.args.iter().position(|arg| arg == "app-server")?;
    let mut launch = base.clone();
    launch.args.truncate(at);
    launch.args.push("storage-maintenance".into());
    launch.args.extend(args.iter().cloned());
    launch.describe = format!("{} (storage maintenance)", base.describe);
    Some(launch)
}

/// The first candidate that maps to a maintenance command.
pub(crate) fn first_launch(candidates: &[BackendLaunch], args: &[String]) -> Option<BackendLaunch> {
    candidates
        .iter()
        .find_map(|base| maintenance_launch(base, args))
}

/// Runs `launch` to completion on the calling thread (call it from a background thread),
/// sending each JSON stdout line and then `Finished`. The child gets the same sanitized
/// environment as the backends (`env_clear` + the launcher allowlist).
///
/// The child is not tied to GPUI's lifetime on purpose: a retention batch or a VACUUM
/// interrupted by a kill is safe (SQLite rolls back; receipts resume), but letting it
/// finish is cheaper than redoing it.
///
/// `marker`: where to record a compaction child's identity. It is written here, on the
/// spawning thread, right after the creation time is read and before any event reaches the UI
/// thread, so a GPUI crash in between cannot leave a running compaction without a marker
/// (review 3 P3-2).
pub(crate) fn run(
    launch: &BackendLaunch,
    marker: Option<&std::path::Path>,
    send: impl Fn(JobEvent),
) {
    let result = run_inner(launch, marker, &send);
    send(JobEvent::Finished(result));
}

fn run_inner(
    launch: &BackendLaunch,
    marker: Option<&std::path::Path>,
    send: &impl Fn(JobEvent),
) -> Result<(), String> {
    let mut command = Command::new(&launch.program);
    command
        .args(&launch.args)
        .env_clear()
        .envs(launch.envs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // GPUI is a windowed app: without this the console backend flashes a window.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start storage maintenance: {error}"))?;
    // Read the creation time here, synchronously, while `child` still holds the process
    // (it is neither waited on nor reaped), so the pid cannot have been reused yet.
    let creation = crate::app::storage_process_identity::child_creation(&child);
    if marker.is_some() {
        crate::app::storage_compaction::write_marker(marker, child.id(), creation);
    }
    send(JobEvent::Spawned(child.id()));
    let stderr = child.stderr.take();
    let stderr_reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stderr) = stderr {
            let mut bytes = Vec::new();
            let _ = stderr.read_to_end(&mut bytes);
            text = String::from_utf8_lossy(&bytes).into_owned();
        }
        text
    });
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Ok(value) = serde_json::from_str::<Value>(line.trim()) {
                send(JobEvent::Line(value));
            }
        }
    }
    let status = child
        .wait()
        .map_err(|error| format!("Storage maintenance did not finish: {error}"))?;
    let stderr = stderr_reader.join().unwrap_or_default();
    if status.success() {
        return Ok(());
    }
    // The CLI writes the reason as the last stderr line (usage errors, an unopenable DB).
    let reason = stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Storage maintenance exited with {status}"));
    Err(crate::shared::redact::scrub(&reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(args: &[&str]) -> BackendLaunch {
        BackendLaunch {
            program: "bun".into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            envs: vec![("ZCODE_RUNTIME_ENV".into(), "desktop".into())],
            describe: "test".into(),
        }
    }

    #[test]
    fn keeps_the_source_entry_and_replaces_the_server_arguments() {
        let source = launch(&[
            "/repo/main.ts",
            "app-server",
            "--stdio",
            "--surface",
            "desktop",
        ]);
        let mapped = maintenance_launch(&source, &["stats".into()]).unwrap();
        assert_eq!(
            mapped.args,
            ["/repo/main.ts", "storage-maintenance", "stats"]
        );
        assert_eq!(mapped.envs, source.envs);

        let compiled = launch(&["app-server", "--stdio"]);
        let mapped = maintenance_launch(&compiled, &["compact".into()]).unwrap();
        assert_eq!(mapped.args, ["storage-maintenance", "compact"]);
    }

    #[test]
    fn skips_launches_that_are_not_the_cli_server() {
        let odd = launch(&["--something"]);
        let good = launch(&["app-server"]);
        assert!(maintenance_launch(&odd, &[]).is_none());
        let first = first_launch(&[odd, good], &["stats".into()]).unwrap();
        assert_eq!(first.args, ["storage-maintenance", "stats"]);
        assert!(first_launch(&[], &[]).is_none());
    }

    #[test]
    fn a_missing_program_finishes_with_an_error() {
        let mut missing = launch(&["storage-maintenance", "stats"]);
        missing.program = "zcode-gpui-test-no-such-program".into();
        let events = std::sync::Mutex::new(Vec::new());
        run(&missing, None, |event| events.lock().unwrap().push(event));
        let events = events.into_inner().unwrap();
        assert!(matches!(events.as_slice(), [JobEvent::Finished(Err(_))]));
    }

    #[test]
    fn the_marker_exists_before_the_spawn_is_reported() {
        let dir = std::env::temp_dir().join(format!("gpui-marker-spawn-{}", uuid::Uuid::now_v7()));
        let marker = dir.join("marker.json");
        let mut quick = launch(&[]);
        (quick.program, quick.args) = if cfg!(windows) {
            ("cmd".into(), vec!["/c".into(), "exit 0".into()])
        } else {
            ("true".into(), vec![])
        };
        quick.envs = std::env::vars().collect();
        let seen = std::sync::Mutex::new(None);
        run(&quick, Some(&marker), |event| {
            if let JobEvent::Spawned(pid) = event {
                let text = std::fs::read_to_string(&marker).unwrap_or_default();
                *seen.lock().unwrap() = Some(text.contains(&format!(r#""pid":{pid}"#)));
            }
        });
        assert_eq!(*seen.lock().unwrap(), Some(true));
        let _ = std::fs::remove_dir_all(dir);
    }
}
