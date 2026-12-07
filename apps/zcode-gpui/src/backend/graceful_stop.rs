//! Graceful backend stop (docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md
//! §2.4, review 3 P1-2).
//!
//! A backend killed outright never reaches `store.close()`, so its `session_runtime_presence`
//! rows stay behind. Once the OS reuses its pid, they keep sessions "in use" and block
//! compaction. Instead, the caller drops the connection's only stdin sender, which ends the
//! writer thread and closes the child's stdin. The CLI's protocol transport treats EOF as
//! shutdown, runs its cleanup and closes the store. The kill (job object / SIGKILL) follows
//! once the process has exited or the grace period is over, and still reaps anything left in
//! the job.

use crate::app::storage_process_identity::process_alive;
use std::time::{Duration, Instant};

/// How long a backend gets to exit on stdin EOF before it is killed.
pub(crate) const STOP_GRACE: Duration = Duration::from_millis(1500);
const STOP_POLL: Duration = Duration::from_millis(50);

/// A backend whose stdin is closed and whose kill is still due.
pub(crate) struct PendingStop {
    /// `None` for links without a local process (remote desktop): killed right away.
    pid: Option<u32>,
    kill: Box<dyn FnOnce() + Send>,
}

impl PendingStop {
    pub(crate) fn new(pid: Option<u32>, kill: Box<dyn FnOnce() + Send>) -> Self {
        Self {
            pid: pid.filter(|pid| *pid != 0),
            kill,
        }
    }

    fn wait_until(&self, deadline: Instant) {
        let Some(pid) = self.pid else { return };
        while Instant::now() < deadline && process_alive(pid) {
            std::thread::sleep(STOP_POLL);
        }
    }

    /// Waits (on the calling thread) until the process exits or `grace` passes, then kills.
    pub(crate) fn finish_after(self, grace: Duration) {
        self.wait_until(Instant::now() + grace);
        (self.kill)();
    }

    /// The usual path: the UI thread never waits.
    pub(crate) fn finish_in_background(self) {
        if self.pid.is_none() {
            (self.kill)();
            return;
        }
        std::thread::spawn(move || self.finish_after(STOP_GRACE));
    }
}

/// App quit: every backend shares one grace period, so quitting waits at most `grace` in total.
pub(crate) fn finish_all(stops: Vec<PendingStop>, grace: Duration) {
    let deadline = Instant::now() + grace;
    for stop in stops {
        stop.wait_until(deadline);
        (stop.kill)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::storage_process_identity::tests::blocking_child;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn flagged_kill(child: std::process::Child) -> (Arc<AtomicBool>, Box<dyn FnOnce() + Send>) {
        let killed = Arc::new(AtomicBool::new(false));
        let flag = killed.clone();
        let kill = Box::new(move || {
            // Record whether the process was still running when the kill came.
            let mut child = child;
            flag.store(matches!(child.try_wait(), Ok(None)), Ordering::SeqCst);
            let _ = child.kill();
            let _ = child.wait();
        });
        (killed, kill)
    }

    #[test]
    fn a_child_that_exits_on_stdin_eof_is_not_killed_while_running() {
        let mut child = blocking_child();
        let pid = child.id();
        // Closing stdin is what dropping the connection's sender does.
        drop(child.stdin.take());
        let (killed_while_running, kill) = flagged_kill(child);
        let started = Instant::now();
        PendingStop::new(Some(pid), kill).finish_after(Duration::from_secs(10));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "waited for the full grace"
        );
        assert!(!killed_while_running.load(Ordering::SeqCst));
    }

    #[test]
    fn a_child_that_ignores_eof_is_killed_after_the_grace() {
        let mut command = if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("30");
            c
        };
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn");
        let pid = child.id();
        drop(child.stdin.take());
        let (killed_while_running, kill) = flagged_kill(child);
        let started = Instant::now();
        finish_all(
            vec![PendingStop::new(Some(pid), kill)],
            Duration::from_millis(300),
        );
        assert!(started.elapsed() >= Duration::from_millis(300));
        assert!(killed_while_running.load(Ordering::SeqCst));
        assert!(!process_alive(pid));
    }

    #[test]
    fn unload_closes_stdin_at_once_and_kills_only_after_the_grace() {
        // A process that keeps running: the kill must come from the background stop.
        let mut child = blocking_child();
        let pid = child.id();
        let _stdin = child.stdin.take(); // held open: this child would not see EOF
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let killed = Arc::new(AtomicBool::new(false));
        let flag = killed.clone();
        let mut ws = crate::backend::workspace::WorkspaceHandle::new(
            std::env::temp_dir().join("zcode-gpui-graceful-stop"),
            vec![],
        );
        ws.inbound = Some(tx);
        ws.process_id = Some(pid);
        ws.kill = Some(Box::new(move || {
            flag.store(true, Ordering::SeqCst);
            let _ = child.kill();
            let _ = child.wait();
        }));
        ws.unload();
        assert!(ws.inbound.is_none() && ws.process_id.is_none());
        // The sender is gone: the writer thread (here: the receiver) sees the channel closed.
        assert!(rx.recv().is_err());
        assert!(!killed.load(Ordering::SeqCst), "killed before the grace");
        let deadline = Instant::now() + STOP_GRACE + Duration::from_secs(5);
        while !killed.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(STOP_POLL);
        }
        assert!(killed.load(Ordering::SeqCst));
    }

    #[test]
    fn a_link_without_a_process_is_killed_at_once() {
        let killed = Arc::new(AtomicBool::new(false));
        let flag = killed.clone();
        PendingStop::new(
            Some(0),
            Box::new(move || flag.store(true, Ordering::SeqCst)),
        )
        .finish_in_background();
        assert!(killed.load(Ordering::SeqCst));
    }
}
