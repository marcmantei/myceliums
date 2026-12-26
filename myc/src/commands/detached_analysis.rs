//! An analysis nobody asked for runs in a process of its own: `myc analyze`,
//! detached from the one that starts it, with its output in a log.
//!
//! * The SessionStart hook starts one and returns at once (#152).
//! * The MCP server waits for one before it answers (#184). In the server
//!   itself, the analysis of a large project would leave a gigabyte behind for
//!   the rest of the session, and a file that crashes a parser would take the
//!   agent's tools with it.

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{bail, Context as _, Result};
use myceliums_core::analyzer;

use crate::repo::data_dir;

/// Replaces the program that is started (default: this `myc`). A test seam for
/// the integration tests (debug builds); release builds ignore it.
#[cfg(debug_assertions)]
const PROGRAM_ENV: &str = "MYC_SESSION_REINDEX_EXE";

/// A log above this size is cut before the next run appends.
const LOG_MAX_BYTES: u64 = 1 << 20;

/// Every run begins with a line that starts like this.
const RUN: &str = "--- ";

/// Starts `myc analyze` for `project`. With `strict_embeddings` that embeds
/// everything and fails if it cannot; otherwise it leaves the model for later.
pub(crate) fn start(
    project: &Path,
    strict_embeddings: bool,
    no_git_check: bool,
    log: &Path,
) -> Result<Child> {
    #[cfg(debug_assertions)]
    let program = std::env::var_os(PROGRAM_ENV).map(PathBuf::from);
    #[cfg(not(debug_assertions))]
    let program: Option<PathBuf> = None;
    let program = match program {
        Some(exe) => exe,
        None => std::env::current_exe().context("cannot locate the myc binary")?,
    };
    let mut args: Vec<OsString> = vec!["analyze".into(), project.into()];
    if strict_embeddings {
        args.extend(["--force".into(), "--strict-embeddings".into()]);
    } else {
        args.push("--automatic".into());
    }
    if no_git_check {
        args.push("--no-git-check".into());
    }
    spawn_detached(&program, &args, log)
}

/// Brings the index of `project` up to date, or builds its first one, and
/// waits for that. When `is_stopped` is set, it goes on without anyone waiting.
pub(crate) fn run(project: &Path, is_stopped: &AtomicBool) -> Result<()> {
    let repo_id = analyzer::repo_id_from_path(project);
    let log = data_dir().join("logs");
    let log = log.join(format!("refresh-{repo_id}.log"));
    // It has an index, or a checkout of the same repository has one.
    let no_git_check = true;
    let mut child = start(project, false, no_git_check, &log)?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if is_stopped.load(Ordering::SeqCst) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if status.success() {
        return Ok(());
    }
    let output = std::fs::read(&log).unwrap_or_default();
    match error_of_last_run(&String::from_utf8_lossy(&output)) {
        Some(error) => bail!("{error}"),
        None => bail!("the analysis broke off ({status})"),
    }
}

/// What the last run in `log` failed with.
fn error_of_last_run(log: &str) -> Option<&str> {
    log.lines()
        .rev()
        .take_while(|line| !line.starts_with(RUN))
        .find_map(|line| line.strip_prefix("Error: "))
}

/// Spawns `program` in its own session, stdin closed, stdout and stderr
/// appended to `log`. When the process that started it exits, init adopts and
/// reaps the child.
fn spawn_detached(program: &Path, args: &[OsString], log: &Path) -> Result<Child> {
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    if std::fs::metadata(log).is_ok_and(|m| m.len() > LOG_MAX_BYTES) {
        let _ = std::fs::remove_file(log);
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .with_context(|| format!("cannot open {}", log.display()))?;
    let _ = writeln!(
        file,
        "{RUN}{} {} {}",
        chrono::Utc::now().to_rfc3339(),
        program.display(),
        args.iter()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    );
    let err = file.try_clone()?;
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(file))
        .stderr(Stdio::from(err));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // SAFETY: setsid is async-signal-safe and touches no memory of the
        // parent; it only moves the child into a new session and process
        // group, away from the parent's terminal and process group.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    // Dropping a std Child neither waits nor kills.
    cmd.spawn()
        .with_context(|| format!("cannot start {}", program.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_detached_child_runs_in_its_own_session_and_logs_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("logs").join("x.log");
        let started = std::time::Instant::now();
        let mut child = spawn_detached(
            Path::new("/bin/sh"),
            &["-c".into(), "echo out; echo err >&2; sleep 2".into()],
            &log,
        )
        .unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        let pid = child.id() as libc::pid_t;
        // SAFETY: getsid only reads the session id of a process.
        let sid = unsafe { libc::getsid(pid) };
        assert_eq!(sid, pid, "child leads its own session");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let text = std::fs::read_to_string(&log).unwrap();
            if text.contains("out\n") && text.contains("err\n") {
                assert!(text.starts_with(RUN), "{text}");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "{text}");
            std::thread::sleep(Duration::from_millis(50));
        }
        // This test process is the parent here (not init), so reap it.
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn the_error_is_that_of_the_last_run() {
        let log = "--- 1 myc analyze\nError: old\n--- 2 myc analyze\nDetecting…\nError: new: why\n";
        assert_eq!(error_of_last_run(log), Some("new: why"));
        let log = "--- 1 myc analyze\nError: old\n--- 2 myc analyze\nDetecting…\n";
        assert_eq!(error_of_last_run(log), None);
    }
}
