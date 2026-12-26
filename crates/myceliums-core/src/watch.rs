//! Notices that files of a project change, for `myc analyze --watch`.
//!
//! The watcher says *that* something changed. Which files the index has not
//! seen is for [`crate::freshness`] to find out.

use crate::checkout::OtherWorktrees;
use crate::error::Result;
use crate::index_scope::IndexScope;
use notify_debouncer_mini::{new_debouncer, DebouncedEventKind, Debouncer};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;
use tokio::sync::mpsc as tokio_mpsc;
use tracing::{info, warn};

/// How long the files are left alone before a change is reported: saving all
/// open files is one change.
const QUIET: Duration = Duration::from_millis(500);

/// Watches the project at `root`, a canonical path.
///
/// The receiver yields once for every batch of changes that may concern the
/// index. The returned `Debouncer` must be kept alive for as long: dropping it
/// stops the watcher.
pub fn start_watching(
    root: &Path,
) -> Result<(
    tokio_mpsc::UnboundedReceiver<()>,
    Debouncer<notify::RecommendedWatcher>,
)> {
    let (sync_tx, sync_rx) = mpsc::channel();
    let mut debouncer = new_debouncer(QUIET, sync_tx).map_err(anyhow::Error::from)?;
    debouncer
        .watcher()
        .watch(root, notify::RecursiveMode::Recursive)
        .map_err(anyhow::Error::from)?;
    info!("Watching {} for file changes", root.display());

    // Bridge from std::sync::mpsc to tokio::sync::mpsc
    let (tx, rx) = tokio_mpsc::unbounded_channel();
    let root = root.to_path_buf();
    std::thread::spawn(move || {
        let other_worktrees = OtherWorktrees::of(&root);
        // Ends when the watcher is dropped.
        while let Ok(events) = sync_rx.recv() {
            let events = match events {
                Ok(events) => events,
                Err(error) => {
                    warn!("File watch error: {:?}", error);
                    continue;
                }
            };
            let scope = IndexScope::for_project(&root).unwrap_or_default();
            // A file that is still being written is reported again at the end.
            let mut ended = events
                .iter()
                .filter(|event| event.kind == DebouncedEventKind::Any);
            let is_change =
                ended.any(|event| may_concern_index(&root, &scope, &other_worktrees, &event.path));
            if is_change && tx.send(()).is_err() {
                break;
            }
        }
    });
    Ok((rx, debouncer))
}

/// Whether a change of `path`, a file or a directory of the project at `root`,
/// may change its index. Not one of hidden files, build output and other git
/// worktrees, unless it is a file that decides what the index holds. Where the
/// project itself lies does not matter.
fn may_concern_index(
    root: &Path,
    scope: &IndexScope,
    other_worktrees: &OtherWorktrees,
    path: &Path,
) -> bool {
    let Ok(inside) = path.strip_prefix(root) else {
        return false;
    };
    if scope.needs_full_analysis(inside) {
        return true;
    }
    let is_skipped = |part: &std::ffi::OsStr| IndexScope::skips_name(&part.to_string_lossy());
    let mut within = path.ancestors().take_while(|dir| *dir != root);
    !inside.iter().any(is_skipped) && !within.any(|dir| other_worktrees.include(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn concerns_index(root: &Path, path: &str) -> bool {
        let scope = IndexScope::for_project(root).unwrap();
        may_concern_index(root, &scope, &OtherWorktrees::of(root), &root.join(path))
    }

    #[test]
    fn only_what_lies_in_the_project_decides_what_concerns_its_index() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".claude/worktrees/build");
        std::fs::create_dir_all(&root).unwrap();
        for path in ["src/a.ts", "a.ts", "src", ".myceliums.toml"] {
            assert!(concerns_index(&root, path), "{path}");
        }
        for path in [
            ".git/index",
            "node_modules/x/a.js",
            "src/target/a.rs",
            "../a.ts",
        ] {
            assert!(!concerns_index(&root, path), "{path}");
        }
    }

    #[test]
    fn a_scip_index_concerns_the_index_wherever_it_lies() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!concerns_index(dir.path(), "target/index.scip"));
        let config = "[analysis]\nscip = [\"target/index.scip\"]\n";
        std::fs::write(dir.path().join(".myceliums.toml"), config).unwrap();
        assert!(concerns_index(dir.path(), "target/index.scip"));
        assert!(!concerns_index(dir.path(), "target/other.scip"));
    }

    #[test]
    fn files_of_another_worktree_do_not_concern_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let main = crate::checkout::tests::repository(dir.path());
        assert!(!concerns_index(&main, "w/src/a.ts"));
        assert!(concerns_index(&main, "src/a.ts"));
        assert!(concerns_index(&main.join("w"), "src/a.ts"));
    }
}
