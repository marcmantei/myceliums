//! Analysis lock to prevent concurrent indexing of the same repository.
//!
//! The lock file lives at `~/.myceliums/data/.locks/{repo_id}.lock` and
//! contains the PID plus an RFC 3339 timestamp. A stale lock (dead process)
//! is cleaned up automatically.
//!
//! The lock sits outside the index directory `data/{repo_id}/` on purpose: a
//! rebuild replaces that directory as a whole (see [`crate::staging`]), and
//! taking the lock never creates it.

use crate::error::Result;
use anyhow::Context;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A guard that holds an analysis lock file. The lock is released when the
/// guard is dropped.
pub struct AnalysisLock {
    lock_path: PathBuf,
}

/// Result of attempting to acquire a lock.
pub enum LockOutcome {
    /// Lock acquired — caller should proceed with analysis.
    Acquired(AnalysisLock),
    /// Another live process already holds the lock.
    AlreadyRunning {
        /// Process id of the holder (0 if the lock file could not be read).
        pid: u32,
    },
}

impl AnalysisLock {
    /// Try to acquire the analysis lock for `repo_id`.
    ///
    /// - Returns `LockOutcome::Acquired` if the lock was obtained.
    /// - Returns `LockOutcome::AlreadyRunning` if another live process holds it.
    /// - Cleans up stale locks left by dead processes automatically.
    pub fn acquire(data_dir: &Path, repo_id: &str) -> Result<LockOutcome> {
        let lock_dir = locks_dir(data_dir);
        fs::create_dir_all(&lock_dir)
            .with_context(|| format!("Failed to create lock dir: {}", lock_dir.display()))?;
        Self::acquire_file(lock_path(data_dir, repo_id))
    }

    /// [`AnalysisLock::acquire`] for any lock file: the same PID lock, held
    /// at `lock_path`, whose directory must exist. A model download holds one
    /// per file, so two processes never write one partial file (#157).
    pub fn acquire_file(lock_path: PathBuf) -> Result<LockOutcome> {
        // Try to detect an existing lock
        if lock_path.exists() {
            if let Ok(content) = fs::read_to_string(&lock_path) {
                if let Some(pid) = parse_lock_pid(&content) {
                    if is_process_alive(pid) {
                        return Ok(LockOutcome::AlreadyRunning { pid });
                    }
                    // Stale lock — process is dead, clean it up
                    tracing::warn!(
                        "Removing stale analysis lock (PID {} is no longer running)",
                        pid
                    );
                }
            }
            // Lock file exists but is unreadable or unparseable — remove it
            let _ = fs::remove_file(&lock_path);
        }

        // Atomically create the lock file. create_new(true) fails if the file
        // already exists, avoiding TOCTOU races between the check above and
        // the write below.
        let lock_content = format!(
            "{}\n{}",
            std::process::id(),
            chrono::Utc::now().to_rfc3339()
        );

        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(_file) => {
                // File created atomically — now write contents
                fs::write(&lock_path, lock_content)?;
                Ok(LockOutcome::Acquired(AnalysisLock { lock_path }))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Race: another process grabbed the lock between our check and
                // our create. Read the winner's PID.
                if let Ok(content) = fs::read_to_string(&lock_path) {
                    if let Some(pid) = parse_lock_pid(&content) {
                        return Ok(LockOutcome::AlreadyRunning { pid });
                    }
                }
                // Unreadable lock from the race winner — treat as locked
                Ok(LockOutcome::AlreadyRunning { pid: 0 })
            }
            Err(e) => Err(e)
                .context("Failed to create analysis lock file")
                .map_err(Into::into),
        }
    }

    /// Explicitly release the lock (also happens on Drop).
    pub fn release(self) {
        // Drop will handle it
        drop(self);
    }
}

impl Drop for AnalysisLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.lock_path);
    }
}

/// The directory of the analysis locks: `data/.locks` under the data home.
pub fn locks_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("data").join(LOCKS_DIR)
}

/// The name of [`locks_dir`] inside `data/`.
pub const LOCKS_DIR: &str = ".locks";

/// The lock file of `repo_id`.
pub fn lock_path(data_dir: &Path, repo_id: &str) -> PathBuf {
    locks_dir(data_dir).join(format!("{repo_id}.lock"))
}

/// How long whoever has the lock of `repo_id` has had it. `None` when nobody
/// does.
pub fn held_for(data_dir: &Path, repo_id: &str) -> Option<Duration> {
    let taken = fs::metadata(lock_path(data_dir, repo_id)).ok()?.modified();
    Some(taken.ok()?.elapsed().unwrap_or_default())
}

/// The PID on the first line of a lock file.
pub fn parse_lock_pid(content: &str) -> Option<u32> {
    content.lines().next()?.trim().parse().ok()
}

/// Whether a process with this PID exists.
#[cfg(unix)]
pub fn is_process_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // Signal 0 checks for existence without sending anything; EPERM means
    // the process exists but belongs to someone else.
    // SAFETY: kill with signal 0 has no side effects.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether a process with this PID exists.
#[cfg(windows)]
pub fn is_process_alive(pid: u32) -> bool {
    use std::ffi::c_void;

    if pid == 0 {
        return false;
    }

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    const ERROR_ACCESS_DENIED: i32 = 5;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
        fn GetExitCodeProcess(process: *mut c_void, exit_code: *mut u32) -> i32;
        fn CloseHandle(object: *mut c_void) -> i32;
    }

    // SAFETY: `OpenProcess` takes only scalar arguments and returns either null
    // on failure or a process handle closed unconditionally below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        // Access denied means the process exists, just under another user or
        // elevation level; treat it as alive so its lock is not taken for stale.
        return std::io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED);
    }

    let mut exit_code: u32 = 0;
    // SAFETY: `handle` is a valid non-null process handle opened with
    // `PROCESS_QUERY_LIMITED_INFORMATION`, and `exit_code` is a valid writable
    // pointer. `CloseHandle` releases `handle` unconditionally before returning.
    let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    unsafe {
        CloseHandle(handle);
    }
    ok != 0 && exit_code == STILL_ACTIVE
}

/// Whether a process with this PID exists.
#[cfg(not(any(unix, windows)))]
pub fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // Fallback for platforms that are neither Unix nor Windows.
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_acquire_and_release() {
        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path();

        // First acquire should succeed
        let outcome = AnalysisLock::acquire(data_dir, "test-repo").unwrap();
        assert!(matches!(outcome, LockOutcome::Acquired(_)));

        // Lock file should exist
        let lock_path = data_dir.join("data/.locks/test-repo.lock");
        assert!(lock_path.exists());
        assert!(
            !data_dir.join("data/test-repo").exists(),
            "taking the lock does not create the index directory"
        );

        // Second acquire should report AlreadyRunning (our own PID is alive)
        let outcome2 = AnalysisLock::acquire(data_dir, "test-repo").unwrap();
        assert!(matches!(outcome2, LockOutcome::AlreadyRunning { .. }));

        // Drop the first lock
        if let LockOutcome::Acquired(lock) = outcome {
            drop(lock);
        }

        // Now acquire should succeed again
        let outcome3 = AnalysisLock::acquire(data_dir, "test-repo").unwrap();
        assert!(matches!(outcome3, LockOutcome::Acquired(_)));
    }

    #[test]
    fn test_stale_lock_cleanup() {
        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path();
        let lock_dir = data_dir.join("data/.locks");
        fs::create_dir_all(&lock_dir).unwrap();

        // Write a lock file with a PID that definitely doesn't exist
        let fake_pid = 99999999;
        let lock_path = lock_dir.join("test-repo.lock");
        fs::write(&lock_path, format!("{}\n2026-01-01T00:00:00Z", fake_pid)).unwrap();

        // Acquire should clean up the stale lock and succeed
        let outcome = AnalysisLock::acquire(data_dir, "test-repo").unwrap();
        assert!(matches!(outcome, LockOutcome::Acquired(_)));
    }

    #[test]
    fn liveness_of_this_and_of_a_dead_process() {
        assert!(is_process_alive(std::process::id()));
        assert!(!is_process_alive(99_999_999));
        assert!(!is_process_alive(u32::MAX));
        assert!(!is_process_alive(0));
    }

    #[test]
    fn live_child_blocks_lock_until_it_exits() {
        use std::process::{Command, Stdio};

        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path();
        let lock_dir = locks_dir(data_dir);
        fs::create_dir_all(&lock_dir).unwrap();

        #[cfg(windows)]
        let mut child = Command::new("findstr")
            .arg("x")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn helper child process");

        #[cfg(not(windows))]
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn helper child process");

        let child_pid = child.id();
        assert!(
            is_process_alive(child_pid),
            "running child process (PID {child_pid}) must report alive"
        );

        let path = lock_path(data_dir, "child-repo");
        fs::write(&path, format!("{child_pid}\n2026-01-01T00:00:00Z")).unwrap();

        // While the child is running, its lock must not be treated as stale.
        let outcome = AnalysisLock::acquire(data_dir, "child-repo").unwrap();
        assert!(
            matches!(outcome, LockOutcome::AlreadyRunning { pid } if pid == child_pid),
            "live child lock must block acquire"
        );
        assert_eq!(
            parse_lock_pid(&fs::read_to_string(&path).unwrap()),
            Some(child_pid)
        );

        // Close stdin so the child exits cleanly, then reap it while keeping
        // `child` alive (on Windows this retains a handle so `OpenProcess`
        // still succeeds and `GetExitCodeProcess` must distinguish exit != STILL_ACTIVE).
        drop(child.stdin.take());
        let _ = child.wait().expect("wait for child exit");
        assert!(
            !is_process_alive(child_pid),
            "exited child process (PID {child_pid}) must report dead while handle is still open"
        );

        // Drop the `Child` handle as well and confirm it stays dead and stale
        // lock cleanup now succeeds.
        drop(child);
        assert!(
            !is_process_alive(child_pid),
            "exited child process (PID {child_pid}) must report dead after handle drop"
        );

        let outcome2 = AnalysisLock::acquire(data_dir, "child-repo").unwrap();
        assert!(
            matches!(outcome2, LockOutcome::Acquired(_)),
            "stale lock from exited child must be cleaned up"
        );
        assert_eq!(
            parse_lock_pid(&fs::read_to_string(&path).unwrap()),
            Some(std::process::id())
        );
    }

    #[test]
    fn concurrent_acquire_respects_live_lock() {
        use std::sync::{Arc, Barrier};

        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path().to_path_buf();

        let holder = match AnalysisLock::acquire(&data_dir, "concurrent-repo").unwrap() {
            LockOutcome::Acquired(lock) => lock,
            LockOutcome::AlreadyRunning { pid } => {
                panic!("initial lock unexpectedly held by PID {pid}")
            }
        };

        let workers = 8;
        let barrier = Arc::new(Barrier::new(workers));
        let mut handles = Vec::with_capacity(workers);

        for _ in 0..workers {
            let dir = data_dir.clone();
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                AnalysisLock::acquire(&dir, "concurrent-repo").unwrap()
            }));
        }

        let my_pid = std::process::id();
        for h in handles {
            let outcome = h.join().unwrap();
            assert!(
                matches!(outcome, LockOutcome::AlreadyRunning { pid } if pid == my_pid),
                "concurrent acquirer must observe the live holder"
            );
        }

        // Lock file must still exist and belong to the original holder.
        let path = lock_path(&data_dir, "concurrent-repo");
        assert_eq!(
            parse_lock_pid(&fs::read_to_string(&path).unwrap()),
            Some(my_pid)
        );

        drop(holder);
        let after = AnalysisLock::acquire(&data_dir, "concurrent-repo").unwrap();
        assert!(matches!(after, LockOutcome::Acquired(_)));
    }

    #[test]
    fn test_parse_lock_pid() {
        assert_eq!(parse_lock_pid("12345\n2026-01-01T00:00:00Z"), Some(12345));
        assert_eq!(parse_lock_pid("12345"), Some(12345));
        assert_eq!(parse_lock_pid(""), None);
        assert_eq!(parse_lock_pid("not-a-number"), None);
    }

    #[test]
    fn test_different_repos_independent() {
        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path();

        let outcome_a = AnalysisLock::acquire(data_dir, "repo-a").unwrap();
        assert!(matches!(outcome_a, LockOutcome::Acquired(_)));

        // Different repo should get its own lock independently
        let outcome_b = AnalysisLock::acquire(data_dir, "repo-b").unwrap();
        assert!(matches!(outcome_b, LockOutcome::Acquired(_)));
    }
}
