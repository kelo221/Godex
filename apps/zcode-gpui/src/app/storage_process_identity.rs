//! Process identity for the detached compaction marker (docs/superpowers/specs/
//! 2026-12-07-storage-retention-and-compaction.md §3 "Detached compaction").
//!
//! A bare pid is not proof that the compaction still runs: after a reboot or a long sleep the
//! OS can hand the pid to an unrelated process (or to this very GPUI), which would keep every
//! backend stopped for up to the marker's max age. So the marker also stores the child's OS
//! creation time, read on the spawning thread while the `Child` handle still pins the pid, and
//! a pid only counts as the compaction when that creation time still matches (review 2 P1-4).
//!
//! - Windows: `GetProcessTimes` creation `FILETIME` (100 ns ticks).
//! - Linux/Android: `/proc/<pid>/stat` field 22 (`starttime`, clock ticks since boot); a zombie
//!   (`Z`/`X` state) is not alive even though its `/proc` entry exists.
//! - macOS: no creation time; only the marker's max age bounds a reused pid.

use std::process::Child;

/// Whether `pid` is the process recorded with `creation`: never pid 0 or this process, the
/// process must run, and a recorded creation time must still match (an unreadable one means
/// the pid now belongs to a process we may not inspect, so it is not our child).
pub(crate) fn identity_alive(pid: u32, creation: Option<u64>) -> bool {
    if pid == 0 || pid == std::process::id() || !process_alive(pid) {
        return false;
    }
    match creation {
        Some(recorded) => creation_time(pid) == Some(recorded),
        None => true,
    }
}

/// Creation time of a child we just spawned. Read through the child's own handle (Windows)
/// or before it is reaped (Unix), so the pid cannot have been reused yet.
#[cfg(windows)]
pub(crate) fn child_creation(child: &Child) -> Option<u64> {
    use std::os::windows::io::AsRawHandle;
    filetime_creation(windows::Win32::Foundation::HANDLE(child.as_raw_handle()))
}

#[cfg(not(windows))]
pub(crate) fn child_creation(child: &Child) -> Option<u64> {
    creation_time(child.id())
}

#[cfg(windows)]
fn filetime_creation(handle: windows::Win32::Foundation::HANDLE) -> Option<u64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetProcessTimes;
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: `handle` is a valid process handle for the duration of the call.
    unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

#[cfg(windows)]
pub(crate) fn creation_time(pid: u32) -> Option<u64> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is only queried and closed right after.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let creation = filetime_creation(handle);
    unsafe {
        let _ = CloseHandle(handle);
    }
    creation
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn creation_time(pid: u32) -> Option<u64> {
    proc_stat(pid)?.1
}

#[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
pub(crate) fn creation_time(_pid: u32) -> Option<u64> {
    None
}

/// `(state, starttime)` from `/proc/<pid>/stat`. The command name may contain spaces and
/// parentheses, so the fields are read after the last `)`.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn proc_stat(pid: u32) -> Option<(char, Option<u64>)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &text[text.rfind(')')? + 1..];
    let mut fields = rest.split_whitespace();
    let state = fields.next()?.chars().next()?;
    // Field 22 overall; the state is field 3, so starttime is 19 fields after it.
    let start = fields.nth(18).and_then(|field| field.parse().ok());
    Some((state, start))
}

#[cfg(windows)]
pub(crate) fn process_alive(pid: u32) -> bool {
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    if pid == 0 {
        return false;
    }
    // SAFETY: the handle is only waited on with a zero timeout and closed right after.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return false;
    };
    // WAIT_TIMEOUT (258): the process has not exited.
    let alive = unsafe { WaitForSingleObject(handle, 0).0 == 258 };
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(handle);
    }
    alive
}

/// A zombie keeps its `/proc` entry until its parent reaps it, but it holds no SQLite handle,
/// so it does not count as running.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn process_alive(pid: u32) -> bool {
    pid != 0 && proc_stat(pid).is_some_and(|(state, _)| !matches!(state, 'Z' | 'X'))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
pub(crate) fn process_alive(pid: u32) -> bool {
    pid != 0
        && std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// A child that runs until its stdin closes.
    pub(crate) fn blocking_child() -> Child {
        let mut command = Command::new(if cfg!(windows) { "findstr" } else { "cat" });
        if cfg!(windows) {
            command.arg("x");
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn a blocking child")
    }

    #[test]
    fn pid_zero_and_this_process_are_never_the_compaction() {
        assert!(process_alive(std::process::id()));
        assert!(!process_alive(0));
        assert!(!identity_alive(0, None));
        let own = creation_time(std::process::id());
        assert!(!identity_alive(std::process::id(), own));
        assert!(!identity_alive(std::process::id(), None));
    }

    #[test]
    fn a_reused_pid_with_another_creation_time_is_not_the_compaction() {
        let mut child = blocking_child();
        let pid = child.id();
        let creation = child_creation(&child);
        if cfg!(any(windows, target_os = "linux", target_os = "android")) {
            assert!(creation.is_some());
            assert_eq!(creation_time(pid), creation);
            assert!(!identity_alive(pid, creation.map(|c| c + 1)));
        }
        assert!(identity_alive(pid, creation));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!identity_alive(pid, creation));
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_zombie_is_not_alive() {
        let mut child = blocking_child();
        let pid = child.id();
        child.kill().unwrap();
        // Not reaped yet: the /proc entry stays until `wait`.
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());
        assert!(!process_alive(pid));
        child.wait().unwrap();
    }
}
