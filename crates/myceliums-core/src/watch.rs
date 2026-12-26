//! File watcher for incremental re-indexing.
//!
//! Uses the `notify` crate for cross-platform file watching with debouncing
//! so that rapid saves don't trigger multiple re-indexes.

use crate::checkout::OtherWorktrees;
use crate::error::Result;
use notify_debouncer_mini::{new_debouncer, DebouncedEventKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;
use tokio::sync::mpsc as tokio_mpsc;
use tracing::{debug, info, warn};

/// Events emitted by the file watcher.
#[derive(Debug, Clone)]
pub enum WatchEvent {
    /// One or more files were changed (created or modified).
    FilesChanged(Vec<PathBuf>),
    /// One or more files were removed.
    FilesRemoved(Vec<PathBuf>),
}

/// Directories and patterns that should be ignored by the watcher.
const IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "__pycache__",
    "target",
    "dist",
    "build",
    ".venv",
    "venv",
];

/// Start watching a directory for file changes.
///
/// Returns a tokio channel receiver that yields [`WatchEvent`]s.
/// The watcher runs on a background thread and debounces events with a 500ms
/// window so rapid saves are batched together.
///
/// The returned `notify_debouncer_mini::Debouncer` must be kept alive for the
/// duration of the watch — dropping it stops the watcher.
pub fn start_watching(
    root: &Path,
) -> Result<(
    tokio_mpsc::UnboundedReceiver<WatchEvent>,
    notify_debouncer_mini::Debouncer<notify::RecommendedWatcher>,
)> {
    let (sync_tx, sync_rx) = mpsc::channel();
    let mut debouncer =
        new_debouncer(Duration::from_millis(500), sync_tx).map_err(anyhow::Error::from)?;

    // Watch recursively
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
        loop {
            match sync_rx.recv() {
                Ok(Ok(events)) => {
                    let mut changed = HashSet::new();
                    let mut removed = HashSet::new();

                    for event in events {
                        let path = &event.path;

                        // Skip ignored directories
                        if should_ignore(&root, &other_worktrees, path) {
                            continue;
                        }

                        match event.kind {
                            DebouncedEventKind::Any => {
                                if path.exists() {
                                    // Only track files, not directories
                                    if path.is_file() {
                                        debug!("File changed: {}", path.display());
                                        changed.insert(path.clone());
                                    }
                                } else {
                                    debug!("File removed: {}", path.display());
                                    removed.insert(path.clone());
                                }
                            }
                            DebouncedEventKind::AnyContinuous => {
                                // Ongoing change, wait for final event
                            }
                            _ => {}
                        }
                    }

                    if !changed.is_empty() {
                        let paths: Vec<PathBuf> = changed.into_iter().collect();
                        if tx.send(WatchEvent::FilesChanged(paths)).is_err() {
                            break;
                        }
                    }
                    if !removed.is_empty() {
                        let paths: Vec<PathBuf> = removed.into_iter().collect();
                        if tx.send(WatchEvent::FilesRemoved(paths)).is_err() {
                            break;
                        }
                    }
                }
                Ok(Err(error)) => {
                    warn!("File watch error: {:?}", error);
                }
                Err(_) => {
                    // Channel closed — watcher was dropped
                    break;
                }
            }
        }
    });

    Ok((rx, debouncer))
}

/// Check whether a path in the project at `root` should be ignored: hidden
/// files, common build directories and other git worktrees. Where the project
/// itself lies does not matter.
fn should_ignore(root: &Path, other_worktrees: &OtherWorktrees, path: &Path) -> bool {
    let inside = path.strip_prefix(root).unwrap_or(path);
    let mut directories = path.ancestors().skip(1).take_while(|dir| *dir != root);
    if inside != path && directories.any(|dir| other_worktrees.include(dir)) {
        return true;
    }
    for component in inside.components() {
        if let std::path::Component::Normal(name) = component {
            let name = name.to_string_lossy();
            if name.starts_with('.') || IGNORED_DIRS.contains(&name.as_ref()) {
                return true;
            }
        }
    }
    false
}

/// Convenience: resolve a root path from a potentially relative path.
pub fn resolve_watch_root(path: &Path) -> Result<PathBuf> {
    std::fs::canonicalize(path)
        .map_err(|e| anyhow::anyhow!("Cannot resolve watch path {}: {}", path.display(), e).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ignored(root: &Path, path: &str) -> bool {
        should_ignore(root, &OtherWorktrees::of(root), &root.join(path))
    }

    #[test]
    fn only_what_lies_in_the_project_decides_what_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".claude/worktrees/build");
        std::fs::create_dir_all(&root).unwrap();
        for path in ["src/a.ts", "a.ts"] {
            assert!(!ignored(&root, path), "{path}");
        }
        for path in [".git/index", "node_modules/x/a.js", "src/target/a.rs"] {
            assert!(ignored(&root, path), "{path}");
        }
    }

    #[test]
    fn files_of_another_worktree_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let main = crate::checkout::tests::repository(dir.path());
        assert!(ignored(&main, "w/src/a.ts"));
        assert!(!ignored(&main, "src/a.ts"));
        assert!(!ignored(&main.join("w"), "src/a.ts"));
    }
}
