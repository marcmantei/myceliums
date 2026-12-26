//! Whether an index is brought up to date before a question is answered from
//! it (#184).
//!
//! An agent edits a file, or commits in its worktree, and asks about the
//! code a moment later. Without `myc analyze` in between it would be answered
//! from the files as they were. So `myc callers` and its like, and the MCP
//! tools, first look whether the index is behind ([`Freshness`]) and, if so,
//! build it again ([`IndexBuild::again`](crate::IndexBuild::again)): a full
//! analysis, which takes a second or a few, because the unchanged symbols keep
//! their vectors. A project for which it takes longer is answered from the
//! index as it is, and the answer says so.

use crate::analyzer::repo_id_from_path;
use crate::cache::is_from_older_version;
use crate::config::ProjectConfig;
use crate::embeddings::IndexEmbeddingMeta;
use crate::freshness::Freshness;
use crate::index_build::BuildRecord;
use crate::other_checkouts::NewWorktree;
use myceliums_storage::schema::VECTOR_GEOMETRY_VERSION;
use myceliums_storage::{RepoInfo, RepoRegistry, Store};
use std::path::Path;
use std::time::Duration;

/// Longest time an answer waits for the index to be brought up to date.
pub const LONGEST_WAIT: Duration = Duration::from_secs(10);

/// Symbols an analysis gets through in a second on a slow machine: the guess
/// for an index that does not say how long it took.
const SYMBOLS_PER_SECOND: f64 = 10_000.0;

/// Whether `info` describes the analysis of the directory it names. An index of
/// e-mail names one that only its synchronization fills.
pub fn is_index_of_project(info: &RepoInfo) -> bool {
    repo_id_from_path(Path::new(&info.path)) == info.id
}

/// What an index needs before a question is answered from it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RefreshNeed {
    /// Nothing: it shows the files as they are, or nobody can tell.
    Nothing,
    /// A full analysis that takes about this long.
    Analysis(Duration),
    /// The same, but not without being asked: the project does not want it
    /// (`auto_refresh = false` in `.myceliums.toml`), or it would take the
    /// vector from every symbol, and a model may need hours to make new ones.
    OnRequest,
}

impl RefreshNeed {
    /// What the index in `store` needs, which `info` describes and which is as
    /// current as `freshness` says.
    pub async fn of(info: &RepoInfo, freshness: &Freshness, store: &Store) -> Self {
        let is_due = freshness.is_behind() || is_from_older_version(info);
        if !is_due || !is_index_of_project(info) {
            return Self::Nothing;
        }
        Self::analysis_of(Path::new(&info.path), info, store).await
    }

    /// What `worktree` needs, which has no index yet.
    pub async fn of_new_worktree(worktree: &NewWorktree, data_dir: &Path) -> Self {
        let like = &worktree.like;
        let db_path = RepoRegistry::repo_db_path(data_dir, &like.id);
        match Store::open_existing(&db_path, &like.id).await {
            Ok(store) => Self::analysis_of(&worktree.project, like, &store).await,
            Err(_) => Self::OnRequest,
        }
    }

    /// An analysis of `project` that takes over what it can from the index in
    /// `store`, which `info` describes.
    async fn analysis_of(project: &Path, info: &RepoInfo, store: &Store) -> Self {
        // An unreadable `.myceliums.toml` fails the analysis, which reports it.
        if let Ok(config) = ProjectConfig::of_project(project) {
            let is_wanted = config.as_ref().is_none_or(|c| c.analysis.auto_refresh);
            if !is_wanted || !takes_over_vectors(config.as_ref(), info, store).await {
                return Self::OnRequest;
            }
        }
        let record = BuildRecord::load(store).await.ok();
        let seconds = record
            .and_then(|record| record.seconds)
            .unwrap_or(f64::from(info.symbol_count) / SYMBOLS_PER_SECOND);
        Self::Analysis(Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX))
    }
}

/// Whether an analysis of the project that `info` describes takes over the
/// vectors of its index below `data_dir`. Otherwise a model has to make all of
/// them again, which an analysis nobody asked for does not start. True for an
/// index without any.
pub async fn keeps_vectors(info: &RepoInfo, data_dir: &Path) -> bool {
    let db_path = RepoRegistry::repo_db_path(data_dir, &info.id);
    let config = ProjectConfig::of_project(info.path.as_ref());
    match (Store::open_existing(&db_path, &info.id).await, config) {
        (Ok(store), Ok(config)) => takes_over_vectors(config.as_ref(), info, &store).await,
        // The analysis reports what is wrong.
        _ => true,
    }
}

/// Whether an analysis with `config` takes over the vectors in `store`, the
/// index `info` describes: this version made them, with the embedder that is
/// configured.
async fn takes_over_vectors(
    config: Option<&ProjectConfig>,
    info: &RepoInfo,
    store: &Store,
) -> bool {
    let recorded = store.get_index_meta(IndexEmbeddingMeta::META_KEY).await;
    let Ok(Some(recorded)) = recorded else {
        return true;
    };
    let section = config.map(|c| c.embedding.clone()).unwrap_or_default();
    let is_same_embedder = match (
        serde_json::from_str::<IndexEmbeddingMeta>(&recorded),
        IndexEmbeddingMeta::from_config(&section),
    ) {
        (Ok(recorded), Ok(configured)) => recorded.fingerprint() == configured.fingerprint(),
        _ => false,
    };
    is_same_embedder && info.vector_geometry_version == VECTOR_GEOMETRY_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout::tests::repository;
    use crate::config::EmbeddingSection;
    use crate::lock::{AnalysisLock, LockOutcome};
    use crate::{BuildOptions, IndexBuild};
    use std::sync::Arc;

    async fn need(data: &Path, info: &RepoInfo) -> RefreshNeed {
        let db_path = RepoRegistry::repo_db_path(data, &info.id);
        let store = Store::open_existing(&db_path, &info.id).await.unwrap();
        let files = Arc::new(store.get_files().await.unwrap());
        let freshness = Freshness::of(info, files, &store).await;
        RefreshNeed::of(info, &freshness, &store).await
    }

    #[tokio::test]
    async fn an_edit_needs_an_analysis_unless_the_project_says_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let project = repository(dir.path()).canonicalize().unwrap();
        let options = BuildOptions {
            skip_embeddings: true,
            ..Default::default()
        };
        let id = repo_id_from_path(&project);
        let LockOutcome::Acquired(lock) = AnalysisLock::acquire(&data, &id).unwrap() else {
            panic!("locked");
        };
        let build = IndexBuild::prepare(&data, &project, None, options);
        let info = build.await.unwrap().run(&lock).await.unwrap().info;
        assert_eq!(need(&data, &info).await, RefreshNeed::Nothing);
        // Written by a version that recorded less.
        let older = RepoInfo {
            call_record_version: 0,
            ..info.clone()
        };
        assert!(matches!(
            need(&data, &older).await,
            RefreshNeed::Analysis(_)
        ));

        std::fs::write(project.join("src/b.ts"), "export const b = 1;").unwrap();
        let RefreshNeed::Analysis(time) = need(&data, &info).await else {
            panic!("nothing to do");
        };
        assert!(time > Duration::ZERO && time < LONGEST_WAIT, "{time:?}");
        // Another project's index that names this directory.
        let mail = RepoInfo {
            id: "email-me".into(),
            ..info.clone()
        };
        let db_path = RepoRegistry::repo_db_path(&data, &info.id);
        let store = Store::open_existing(&db_path, &info.id).await.unwrap();
        let behind = Freshness::new(&mail, None, Some(1));
        assert_eq!(
            RefreshNeed::of(&mail, &behind, &store).await,
            RefreshNeed::Nothing
        );

        // Another embedder than the one the index has vectors of.
        let set_embedder = async |section: &EmbeddingSection| {
            let meta = IndexEmbeddingMeta::from_config(section).unwrap();
            let json = serde_json::to_string(&meta).unwrap();
            let key = IndexEmbeddingMeta::META_KEY;
            store.set_index_meta(key, &json).await.unwrap();
        };
        set_embedder(&EmbeddingSection::default()).await;
        assert!(matches!(need(&data, &info).await, RefreshNeed::Analysis(_)));
        assert!(keeps_vectors(&info, &data).await);
        let other = EmbeddingSection {
            model: "multilingual-e5-small".into(),
            ..Default::default()
        };
        set_embedder(&other).await;
        assert_eq!(need(&data, &info).await, RefreshNeed::OnRequest);
        assert!(!keeps_vectors(&info, &data).await);

        set_embedder(&EmbeddingSection::default()).await;
        let config = project.join(crate::config::CONFIG_FILENAME);
        std::fs::write(config, "[analysis]\nauto_refresh = false\n").unwrap();
        assert_eq!(need(&data, &info).await, RefreshNeed::OnRequest);
    }
}
