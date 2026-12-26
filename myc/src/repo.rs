//! The myceliums data directory and resolution of a repository argument to a registered repo.

use anyhow::{Context, Result};
use myceliums_storage::{RepoInfo, RepoRegistry};
use std::path::PathBuf;

/// The myceliums data home. `MYCELIUMS_DATA_DIR` overrides `~/.myceliums`,
/// the same test/dev seam the MCP server honours, so the CLI and hooks read
/// the index the server in the same environment reads.
pub(crate) fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("MYCELIUMS_DATA_DIR") {
        return PathBuf::from(dir);
    }
    dirs::home_dir()
        .expect("Could not find home directory")
        .join(".myceliums")
}

/// The read side of the CLI: commands that read an index take a
/// [`myceliums_core::RepoGraph`] snapshot from this service instead of
/// opening the store themselves. The service checks the id against the
/// registry and opens the index with `Store::open_existing`, so a read never
/// creates a database directory.
pub(crate) fn graph_service() -> myceliums_core::GraphService {
    myceliums_core::GraphService::new(data_dir())
}

pub(crate) fn registry_path() -> PathBuf {
    data_dir().join("repos.json")
}

/// Resolves a user-supplied repository reference (registered id or project
/// path) to a registered repo id.
///
/// Ids go through [`RepoRegistry::require`], the shared choke point, so a
/// malformed id is never turned into a path and an unknown one yields an
/// error that lists the known ids.
pub(crate) fn lookup_repo_id(registry: &RepoRegistry, repo: &str) -> Result<String> {
    match registry.require(repo) {
        Ok(info) => Ok(info.id.clone()),
        Err(err) => match registry.find_by_path(repo) {
            Some(info) => {
                RepoRegistry::validate_registered_repo_id(&info.id)?;
                Ok(info.id.clone())
            }
            None => Err(anyhow::anyhow!(
                "{err} A registered project path is accepted too."
            )),
        },
    }
}

pub(crate) fn resolve_repo(repo: &str) -> Result<(String, RepoInfo)> {
    let registry = RepoRegistry::load(&registry_path())?;
    let repo_id = lookup_repo_id(&registry, repo)?;
    let info = registry
        .get(&repo_id)
        .cloned()
        .expect("lookup_repo_id returns registered ids");
    Ok((repo_id, info))
}

/// The index of the project around the working directory. A linked git worktree
/// without one gets it now, if another checkout has one (#184).
pub(crate) async fn index_here(registry: &RepoRegistry) -> Result<Option<RepoInfo>> {
    let here = std::env::current_dir().context("Cannot read the working directory")?;
    match crate::refresh::index_of_new_worktree(registry, &here).await {
        Ok(Some(info)) => return Ok(Some(info)),
        Ok(None) => {}
        Err(e) => eprintln!("⚠ This worktree gets no index of its own: {e:#}"),
    }
    Ok(registry.find_containing(&here).cloned())
}

/// The repository `repo` names; without one that of the working directory, or
/// else the one analyzed last.
pub(crate) async fn resolve_repo_or_latest(repo: Option<&str>) -> Result<RepoInfo> {
    if let Some(r) = repo {
        return Ok(resolve_repo(r)?.1);
    }
    let registry = RepoRegistry::load(&registry_path())?;
    if let Some(info) = index_here(&registry).await? {
        eprintln!("Resolved repository: {} ({})", info.name, info.id);
        return Ok(info);
    }
    // Fall back to the latest repo if cwd is not in any indexed repo
    if let Some(&latest) = registry.list().last() {
        eprintln!(
            "Using latest repository as fallback: {} ({})",
            latest.name, latest.id
        );
        return Ok(latest.clone());
    }
    anyhow::bail!("No repositories analyzed yet. Run: myc analyze <path>");
}

/// A missing index (`no index at <path>`) is fixed by analyzing the project
/// again: say so above the error (#118). Other errors pass unchanged.
pub(crate) fn hint_for_missing_index(e: anyhow::Error) -> anyhow::Error {
    use myceliums_core::MyceliumError;
    use myceliums_storage::StorageError;
    let missing = e.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<StorageError>(),
            Some(StorageError::NoIndex(_))
        ) || matches!(
            cause.downcast_ref::<MyceliumError>(),
            Some(MyceliumError::Store(StorageError::NoIndex(_)))
        )
    });
    if missing {
        e.context(
            "This repository has no index on disk. Run `myc analyze <project path>` to build it.",
        )
    } else {
        e
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use myceliums_storage::{RepoInfo, RepoRegistry};

    fn registry_with(ids: &[(&str, &str)]) -> RepoRegistry {
        let mut registry = RepoRegistry::default();
        for (id, path) in ids {
            registry.register(RepoInfo {
                id: id.to_string(),
                name: id.to_string(),
                path: path.to_string(),
                analyzed_at: String::new(),
                symbol_count: 0,
                file_count: 0,
                analyzed_commit: None,
                vector_geometry_version: 0,
                classification_version: 0,
                call_record_version: 0,
            });
        }
        registry
    }

    #[test]
    fn a_missing_index_suggests_myc_analyze() {
        let no_index = || myceliums_storage::StorageError::NoIndex("/data/r".into());
        for err in [
            anyhow::Error::from(no_index()),
            anyhow::Error::from(myceliums_core::MyceliumError::from(no_index())),
            anyhow::Error::from(no_index()).context("reading the graph"),
        ] {
            let report = format!("{:#}", hint_for_missing_index(err));
            assert!(
                report.starts_with("This repository has no index on disk. Run `myc analyze"),
                "{report}"
            );
            assert!(report.contains("no index at /data/r"), "{report}");
        }
        let other = hint_for_missing_index(anyhow::anyhow!("disk full"));
        assert_eq!(format!("{other:#}"), "disk full");
    }

    #[test]
    fn lookup_repo_id_accepts_registered_id_or_path() {
        let registry = registry_with(&[("proj-1a2b", "/src/proj")]);
        assert_eq!(lookup_repo_id(&registry, "proj-1a2b").unwrap(), "proj-1a2b");
        assert_eq!(lookup_repo_id(&registry, "/src/proj").unwrap(), "proj-1a2b");
    }

    #[test]
    fn lookup_repo_id_rejects_unknown_and_traversal_with_known_ids() {
        let registry = registry_with(&[("proj-1a2b", "/src/proj")]);
        for bad in ["nope", "../proj-1a2b", "/elsewhere"] {
            let msg = lookup_repo_id(&registry, bad).unwrap_err().to_string();
            assert!(
                msg.contains("proj-1a2b") || msg.contains("invalid"),
                "{msg}"
            );
        }
        let msg = lookup_repo_id(&registry, "nope").unwrap_err().to_string();
        assert!(msg.contains("Known repo ids: proj-1a2b"), "{msg}");
    }

    #[test]
    fn lookup_repo_id_never_returns_a_path_like_registered_id() {
        // A tampered registry entry must not reach `remove_dir_all`.
        let registry = registry_with(&[("../../victim", "/src/victim")]);
        assert!(lookup_repo_id(&registry, "/src/victim").is_err());
        assert!(lookup_repo_id(&registry, "../../victim").is_err());
    }
}
