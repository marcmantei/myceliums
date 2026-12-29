//! A full analysis of a project, from its files to the index in use.
//!
//! The new index is built next to the one in use and takes its place once it
//! is complete (#175): readers keep the previous one, whole, until then, and
//! a run that fails or is cancelled leaves it as it was. `myc analyze`, the
//! MCP `analyze` tool, `--watch` and the refresh before an answer (#184) all
//! run this.

use crate::analyzer::{repo_id_from_path, repo_name_from_path, AnalysisResult, Analyzer};
use crate::cache::get_head_commit;
use crate::community::{CommunityPlan, CommunityState, CommunityStatus};
use crate::config::ProjectConfig;
use crate::embedding_stats::EmbeddingStats;
use crate::embeddings::{EmbedOptions, IndexEmbeddingMeta, PreviousVectors};
use crate::error::Result;
use crate::freshness::{files_to_read, record_read_besides};
use crate::index_scope::IndexScope;
use crate::lock::{AnalysisLock, LockOutcome};
use crate::other_checkouts::{CheckoutIndex, NewWorktree};
use crate::process::ProcessTracer;
use crate::progress::{AnalysisPhase, ProgressReporter, SilentReporter};
use crate::service::GraphService;
use crate::staging::StagedIndex;
use crate::{AnalysisCancelled, CancelCheck};
use myceliums_storage::{schema, RepoInfo, RepoRegistry, Store};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::warn;

/// The most that the clock of file times is behind the time of day.
const CLOCK_TICK: Duration = Duration::from_millis(20);

/// What the one who asked for an analysis chose. The index keeps it, so that
/// a refresh repeats it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildOptions {
    /// Embed nothing; symbols whose text is unchanged keep their vectors. This
    /// is about one run: an index that has vectors stays an index with
    /// vectors ([`BuildRecord::load`]).
    #[serde(skip)]
    pub skip_embeddings: bool,
    /// Detect no communities.
    pub skip_communities: bool,
    /// SCIP indexes to read besides those the configuration names (#219).
    pub scip: Vec<PathBuf>,
}

/// How an index was built, kept in the index.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildRecord {
    /// What was asked for.
    pub options: BuildOptions,
    /// How long the build took without the embedding: about what the next one
    /// takes, which finds the vectors of unchanged symbols. `None` for an index
    /// from before #184.
    pub seconds: Option<f64>,
    /// The commit of the last snapshot for `detect_architecture_drift`.
    snapshot_commit: Option<String>,
    /// Whether nobody asked for the index: a new worktree got it with the
    /// first question ([`NewWorktree`]).
    is_automatic: bool,
}

impl BuildRecord {
    /// Key under which the record is stored in the `index_meta` table.
    pub const META_KEY: &'static str = "build";

    /// The record of the index in `store`. An index that has an embedder is to
    /// have vectors, whatever its last run did: `myc session` leaves them out
    /// to start quickly. For an index without a record, from before #184, what
    /// it holds tells what was asked for.
    pub async fn load(store: &Store) -> Result<Self> {
        let mut record = match store.get_index_meta(Self::META_KEY).await? {
            Some(json) => serde_json::from_str(&json)?,
            None => {
                let communities = CommunityStatus::load(store).await?;
                let mut record = Self::default();
                record.options.skip_communities =
                    communities.is_some_and(|status| status.state == CommunityState::Skipped);
                record
            }
        };
        let embedder = store.get_index_meta(IndexEmbeddingMeta::META_KEY).await?;
        record.options.skip_embeddings = embedder.is_none();
        Ok(record)
    }

    async fn record(&self, store: &Store) -> Result<()> {
        let json = serde_json::to_string(self)?;
        Ok(store.set_index_meta(Self::META_KEY, &json).await?)
    }
}

/// A full analysis, ready to run.
pub struct IndexBuild {
    data_dir: PathBuf,
    project: PathBuf,
    repo_id: String,
    config: Option<ProjectConfig>,
    options: BuildOptions,
    previous: Option<PreviousVectors>,
    previous_record: BuildRecord,
    other_checkouts: Vec<CheckoutIndex>,
    embed_later: bool,
    /// Whether nobody asked for this run.
    is_refresh: bool,
    is_automatic: bool,
    progress: Arc<dyn ProgressReporter>,
    cancel: Option<CancelCheck>,
    service: Option<Arc<GraphService>>,
}

/// The index a full analysis has put in place.
pub struct BuiltIndex {
    /// Its entry in the registry.
    pub info: RepoInfo,
    /// What the analysis found, with the time of every phase.
    pub analysis: AnalysisResult,
    /// How many communities there are.
    pub communities: usize,
    /// Whether they are complete, and why not.
    pub community_status: CommunityStatus,
    /// How many processes were traced.
    pub processes: usize,
    /// The model for the symbols left without a vector, if
    /// [`IndexBuild::embed_later`] left any.
    pub pending_model: Option<String>,
}

impl BuiltIndex {
    /// Embeds the symbols that [`IndexBuild::embed_later`] left without a
    /// vector, and waits for it, while the graph is in use already (#243).
    /// Whatever ends this early leaves what it has embedded, and the next
    /// analysis embeds the rest.
    ///
    /// An error of the model, of the embedding server or of a write is no error
    /// of this function: [`BuiltIndex::analysis`] says what became of the
    /// symbols.
    pub async fn embed_pending(
        &mut self,
        data_dir: &Path,
        options: EmbedOptions,
        progress: &dyn ProgressReporter,
    ) -> Result<()> {
        let started = Instant::now();
        let live = RepoRegistry::repo_db_path(data_dir, &self.info.id);
        let store = Store::open_existing(&live, &self.info.id).await?;
        let report = |embedded| progress.report(AnalysisPhase::GeneratingEmbeddings(embedded));
        let outcome = crate::embed_pending(&store, options, Some(&report), &|| false).await;

        let analysis = &mut self.analysis;
        let has_failed = outcome.is_err();
        analysis.embedding_error = match outcome {
            Ok(outcome) => {
                analysis.embeddings_cut = outcome.cut;
                outcome.refusal
            }
            Err(e) => Some(format!("{e:#}")),
        };
        // The account of all runs that embedded this index, also of one that
        // ended with an error.
        if let Some(stats) = EmbeddingStats::load(&store).await? {
            analysis.embedding_count = stats.symbols_embedded;
            analysis.symbols_embedded = stats.symbols_embedded;
            analysis.embedding_failures = stats.embedding_failures;
            analysis.embeddings_pending = stats
                .symbols_total
                .saturating_sub(stats.symbols_embedded + stats.embedding_failures);
        }
        if has_failed {
            // The store that did not take the vectors may not have taken the
            // account of them either (#272).
            analysis.embedding_failures += std::mem::take(&mut analysis.embeddings_pending);
        }
        let embedding_ms = started.elapsed().as_secs_f64() * 1000.0;
        analysis.timing = analysis
            .timing
            .take()
            .map(|timing| timing.with_embedding(embedding_ms));
        Ok(())
    }
}

impl IndexBuild {
    /// Prepares the analysis of `project`, a canonical path: looks up the
    /// vectors that its previous index and other checkouts of the project
    /// already have (#151, #184).
    pub async fn prepare(
        data_dir: &Path,
        project: &Path,
        config: Option<ProjectConfig>,
        options: BuildOptions,
    ) -> Result<Self> {
        let repo_id = repo_id_from_path(project);
        RepoRegistry::validate_repo_id(&repo_id).map_err(anyhow::Error::from)?;
        let registry = RepoRegistry::load(&registry_path(data_dir))?;
        let live = RepoRegistry::repo_db_path(data_dir, &repo_id);
        let (mut previous, mut previous_record) = (None, BuildRecord::default());
        // Only an index the registry knows; it says how the vectors are laid
        // out. What cannot be read is computed again.
        if let (Some(info), Ok(live)) = (
            registry.get(&repo_id),
            Store::open_existing(&live, &repo_id).await,
        ) {
            previous = PreviousVectors::load(&live, info.vector_geometry_version)
                .await
                .unwrap_or_else(|e| {
                    warn!("cannot read the vectors of the previous index: {e}");
                    None
                });
            previous_record = BuildRecord::load(&live).await.unwrap_or_default();
        }
        let embedding = config.as_ref().map(|config| config.embedding.clone());
        let embedding = embedding.unwrap_or_default();
        Ok(Self {
            other_checkouts: CheckoutIndex::of_project(&registry, data_dir, project, &embedding)
                .await,
            data_dir: data_dir.to_path_buf(),
            project: project.to_path_buf(),
            repo_id,
            config,
            options,
            previous,
            previous_record,
            embed_later: false,
            is_refresh: false,
            is_automatic: false,
            progress: Arc::new(SilentReporter),
            cancel: None,
            service: None,
        })
    }

    /// Prepares to build the index that `info` describes again, the way it was
    /// asked for (#184).
    ///
    /// Such a run adds to the history of the architecture only once per
    /// commit, so that a day of edits does not push out what was recorded
    /// before.
    pub async fn again(data_dir: &Path, info: &RepoInfo) -> Result<Self> {
        let project = PathBuf::from(&info.path);
        if !crate::refresh::is_index_of_project(info) {
            crate::error::bail!("{} is not the analysis of {}", info.id, info.path);
        }
        let options = record_of(data_dir, info).await?.options;
        let config = ProjectConfig::of_project(&project)?;
        let build = Self::prepare(data_dir, &project, config, options).await?;
        Ok(Self {
            is_refresh: true,
            is_automatic: build.previous_record.is_automatic,
            ..build
        })
    }

    /// Prepares the first index of `worktree`, built the way the repository's
    /// other index was asked for (#184).
    pub async fn of_new_worktree(data_dir: &Path, worktree: &NewWorktree) -> Result<Self> {
        let options = BuildOptions {
            // Those name files of the other checkout.
            scip: Vec::new(),
            ..record_of(data_dir, &worktree.like).await?.options
        };
        let config = ProjectConfig::of_project(&worktree.project)?;
        let build = Self::prepare(data_dir, &worktree.project, config, options).await?;
        Ok(Self {
            is_refresh: true,
            is_automatic: true,
            ..build
        })
    }

    /// Leaves the symbols that need the model without a vector, for
    /// [`embed_pending`](crate::embed_pending) to embed once the index is in
    /// use (#157).
    pub fn embed_later(mut self) -> Self {
        self.embed_later = true;
        self
    }

    /// Reports the phases to `progress`.
    pub fn with_progress(mut self, progress: Arc<dyn ProgressReporter>) -> Self {
        self.progress = progress;
        self
    }

    /// Stops, with an error, when `is_cancelled` says so before the new index
    /// is in place.
    pub fn with_cancel(mut self, is_cancelled: CancelCheck) -> Self {
        self.cancel = Some(is_cancelled);
        self
    }

    /// Makes `service` forget what it holds of the index that is replaced.
    pub fn with_service(mut self, service: Arc<GraphService>) -> Self {
        self.service = Some(service);
        self
    }

    /// The vectors of the index that is replaced.
    pub fn previous_vectors(&self) -> Option<&PreviousVectors> {
        self.previous.as_ref()
    }

    /// The other checkouts whose vectors the new index can take.
    pub fn other_checkouts(&self) -> &[CheckoutIndex] {
        &self.other_checkouts
    }

    /// Builds the index and puts it in place. `_lock` is the analysis lock of
    /// the repository.
    pub async fn run(self, _lock: &AnalysisLock) -> Result<BuiltIndex> {
        let started = Instant::now();
        // Files edited and commits made while this runs count as changes
        // since.
        let analyzed_at = chrono::Utc::now().to_rfc3339();
        let analyzed_commit = get_head_commit(&self.project).ok();
        // The clock of file times can be a tick behind, except on macOS: a file
        // that is read now and edited right after would seem to be older.
        if cfg!(not(target_os = "macos")) {
            tokio::time::sleep(CLOCK_TICK).await;
        }
        let files = {
            let scope = IndexScope::new(self.config.as_ref())?;
            let project = self.project.clone();
            tokio::task::spawn_blocking(move || files_to_read(&project, &scope)).await?
        };

        let live = RepoRegistry::repo_db_path(&self.data_dir, &self.repo_id);
        let staged = StagedIndex::create(&live)?;
        let store = Store::open(staged.path(), &self.repo_id).await?;
        let communities = CommunityPlan::new(
            self.config.as_ref().map(|config| &config.community),
            self.options.skip_communities,
            "`skip_communities`",
        );
        let mut analyzer = match self.config.clone() {
            Some(config) => Analyzer::with_config(store, self.project.clone(), config),
            None => Analyzer::new(store, self.project.clone()),
        }
        .set_skip_embeddings(self.options.skip_embeddings)
        .defer_embeddings(self.embed_later && !self.options.skip_embeddings)
        .with_previous_vectors(self.previous)
        .with_other_checkouts(self.other_checkouts)
        .with_scip(self.options.scip.clone())
        .with_progress(self.progress.clone());
        if let Some(cancel) = &self.cancel {
            analyzer = analyzer.with_cancel(cancel.clone());
        }
        let mut analysis = analyzer.analyze().await?;
        drop(analyzer);
        let check_cancelled = || match &self.cancel {
            Some(is_cancelled) if is_cancelled() => Err(AnalysisCancelled),
            _ => Ok(()),
        };
        check_cancelled()?;

        let store = Store::open(staged.path(), &self.repo_id).await?;
        let symbols = store.get_symbols().await?;
        let relationships = store.get_relationships().await?;
        self.progress.report(AnalysisPhase::DetectingCommunities);
        let phase = Instant::now();
        let detection = communities
            .execute(&store, &symbols, &relationships, &self.repo_id)
            .await?;
        let communities_ms = phase.elapsed().as_secs_f64() * 1000.0;
        check_cancelled()?;

        self.progress.report(AnalysisPhase::TracingProcesses);
        let phase = Instant::now();
        let processes = ProcessTracer::trace(&symbols, &relationships, &self.repo_id)?;
        let processes = store.store_processes(&processes).await?;
        let processes_ms = phase.elapsed().as_secs_f64() * 1000.0;
        analysis.timing = analysis
            .timing
            .map(|timing| timing.with_graph_phases(communities_ms, processes_ms));
        // The next build does not repeat the model's work.
        let taken = analysis.embeddings_reused + analysis.embeddings_shared;
        let ran_model =
            !self.options.skip_embeddings && !self.embed_later && analysis.symbols_total > taken;
        let model_ms = match &analysis.timing {
            Some(timing) if ran_model => timing.embedding_generation_ms,
            _ => 0.0,
        };

        let embedder = match analysis.embeddings_pending {
            0 => None,
            _ => crate::index_embedding_meta(&store).await.ok(),
        };
        let is_new_commit = self.previous_record.snapshot_commit != analyzed_commit;
        let keeps_snapshot = !self.is_refresh || is_new_commit && analyzed_commit.is_some();
        let record = BuildRecord {
            options: self.options,
            seconds: Some(started.elapsed().as_secs_f64() - model_ms / 1000.0),
            snapshot_commit: match keeps_snapshot {
                true => analyzed_commit.clone(),
                false => self.previous_record.snapshot_commit,
            },
            is_automatic: self.is_automatic,
        };
        record.record(&store).await?;
        record_read_besides(&store, files).await?;
        drop(store);
        check_cancelled()?;

        self.progress.report(AnalysisPhase::ReplacingIndex);
        let forget = || {
            if let Some(service) = &self.service {
                service.invalidate(&self.repo_id);
            }
        };
        // What is cached points at the directory that is replaced.
        forget();
        staged.commit()?;
        let info = RepoInfo {
            id: self.repo_id.clone(),
            name: repo_name_from_path(&self.project),
            path: self.project.to_string_lossy().to_string(),
            analyzed_at,
            symbol_count: analysis.symbol_count as u32,
            file_count: analysis.file_count as u32,
            analyzed_commit: analyzed_commit.clone(),
            vector_geometry_version: schema::VECTOR_GEOMETRY_VERSION,
            classification_version: schema::SYMBOL_CLASSIFICATION_VERSION,
            call_record_version: schema::CALL_RECORD_VERSION,
        };
        RepoRegistry::update(&registry_path(&self.data_dir), |registry| {
            registry.register(info.clone())
        })?;
        // From here on readers see the new index with its entry.
        forget();

        // For detect_architecture_drift. A failure costs that history, not
        // the index.
        if keeps_snapshot {
            let snapshot = crate::build_snapshot(&self.repo_id, &symbols, &relationships);
            let commit = analyzed_commit.as_deref();
            if let Err(e) = crate::record_snapshot(&self.data_dir, &snapshot, commit) {
                warn!("cannot record the graph snapshot: {e}");
            }
        }
        Ok(BuiltIndex {
            info,
            analysis,
            communities: detection.communities.len(),
            community_status: detection.status,
            processes,
            pending_model: embedder.map(|embedder| embedder.model),
        })
    }
}

fn registry_path(data_dir: &Path) -> PathBuf {
    data_dir.join("repos.json")
}

/// How the index that `info` describes was built.
async fn record_of(data_dir: &Path, info: &RepoInfo) -> Result<BuildRecord> {
    let db_path = RepoRegistry::repo_db_path(data_dir, &info.id);
    BuildRecord::load(&Store::open_existing(&db_path, &info.id).await?).await
}

/// Deletes the indexes that new worktrees got without anybody asking
/// ([`IndexBuild::of_new_worktree`]) and whose worktree is gone. Returns how
/// many there were.
pub async fn remove_indexes_of_gone_worktrees(data_dir: &Path) -> Result<usize> {
    let mut removed = 0;
    let registry = RepoRegistry::load(&registry_path(data_dir))?;
    // Not one on a volume that is not mounted.
    let is_gone = |info: &&RepoInfo| {
        let project = Path::new(&info.path);
        matches!(project.try_exists(), Ok(false)) && project.parent().is_some_and(Path::is_dir)
    };
    for info in registry.repos.values().filter(is_gone) {
        let record = record_of(data_dir, info).await;
        if !record.is_ok_and(|record| record.is_automatic) {
            continue;
        }
        if let LockOutcome::Acquired(_lock) = AnalysisLock::acquire(data_dir, &info.id)? {
            crate::delete_index(data_dir, &info.id)?;
            let _ = std::fs::remove_dir_all(crate::snapshot_dir(data_dir, &info.id));
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout::tests::repository;

    fn lock(data: &Path, project: &Path) -> AnalysisLock {
        match AnalysisLock::acquire(data, &repo_id_from_path(project)).unwrap() {
            LockOutcome::Acquired(lock) => lock,
            LockOutcome::AlreadyRunning { pid } => panic!("locked by {pid}"),
        }
    }

    async fn record(data: &Path, info: &RepoInfo) -> BuildRecord {
        record_of(data, info).await.unwrap()
    }

    fn snapshots(data: &Path, info: &RepoInfo) -> usize {
        crate::list_snapshots(data, &info.id).unwrap().len()
    }

    /// `--skip-embeddings --skip-communities`, then an edit.
    #[tokio::test]
    async fn a_refresh_repeats_what_was_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let project = repository(dir.path()).canonicalize().unwrap();
        let options = BuildOptions {
            skip_embeddings: true,
            skip_communities: true,
            scip: Vec::new(),
        };
        let build = IndexBuild::prepare(&data, &project, None, options.clone());
        let lock = lock(&data, &project);
        let first = build.await.unwrap().run(&lock).await.unwrap();
        assert_eq!(record(&data, &first.info).await.options, options);
        assert_eq!(snapshots(&data, &first.info), 1);

        std::fs::write(project.join("src/b.ts"), "export const b = 1;").unwrap();
        let build = IndexBuild::again(&data, &first.info).await.unwrap();
        let second = build.run(&lock).await.unwrap();
        assert_eq!(second.info.file_count, first.info.file_count + 1);
        let state = second.community_status.state;
        assert_eq!(state, CommunityState::Skipped);
        assert_eq!(record(&data, &second.info).await.options, options);
        // Not in a commit: no entry in the history of the architecture.
        assert_eq!(snapshots(&data, &second.info), 1);
    }

    #[tokio::test]
    async fn the_index_a_worktree_got_goes_with_the_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let project = repository(dir.path()).canonicalize().unwrap();
        let beside = project.with_file_name("beside");
        let options = BuildOptions {
            skip_embeddings: true,
            ..Default::default()
        };
        for asked_for in [&project, &project.join("w")] {
            let build = IndexBuild::prepare(&data, asked_for, None, options.clone());
            let lock = lock(&data, asked_for);
            build.await.unwrap().run(&lock).await.unwrap();
        }
        let registry = RepoRegistry::load(&registry_path(&data)).unwrap();
        let worktree = NewWorktree::around(&registry, &beside).unwrap();
        let build = IndexBuild::of_new_worktree(&data, &worktree).await.unwrap();
        let built = build.run(&lock(&data, &beside)).await.unwrap();
        assert_eq!(record(&data, &built.info).await.options, options);
        // Also after a refresh nobody asked for this index.
        let build = IndexBuild::again(&data, &built.info).await.unwrap();
        build.run(&lock(&data, &beside)).await.unwrap();
        assert_eq!(remove_indexes_of_gone_worktrees(&data).await.unwrap(), 0);

        std::fs::remove_dir_all(&beside).unwrap();
        std::fs::remove_dir_all(project.join("w")).unwrap();
        assert_eq!(remove_indexes_of_gone_worktrees(&data).await.unwrap(), 1);
        let registry = RepoRegistry::load(&registry_path(&data)).unwrap();
        assert!(registry.get(&built.info.id).is_none());
        assert!(!RepoRegistry::repo_db_path(&data, &built.info.id).exists());
        // Somebody asked for the other one.
        let w = repo_id_from_path(&project.join("w"));
        assert!(registry.get(&w).is_some());
    }

    /// #243: the graph is in use before the model ran, and what the model or
    /// the server does not do is said, not lost.
    #[tokio::test]
    async fn an_index_is_embedded_while_it_is_in_use() {
        use crate::pending_embeddings::tests::{config, embedding_server_with};
        use std::sync::atomic::{AtomicBool, Ordering};
        let is_down = Arc::new(AtomicBool::new(true));
        let server_is_down = is_down.clone();
        let (base_url, _) =
            embedding_server_with(move |_| server_is_down.load(Ordering::SeqCst).then_some(503))
                .await;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let project = repository(dir.path()).canonicalize().unwrap();
        std::fs::write(project.join("src/b.ts"), "export function b() {}").unwrap();
        let lock = lock(&data, &project);
        let build = || async {
            let options = BuildOptions::default();
            let config = Some(config(&base_url));
            let build = IndexBuild::prepare(&data, &project, config, options).await;
            let built = build.unwrap().embed_later().run(&lock).await;
            built.unwrap()
        };
        let options = EmbedOptions::default();

        let mut built = build().await;
        let total = built.analysis.symbols_total;
        assert!(total > 0);
        assert_eq!(built.analysis.embeddings_pending, total);
        let registry = RepoRegistry::load(&registry_path(&data)).unwrap();
        assert!(registry.get(&built.info.id).is_some(), "in use already");
        built
            .embed_pending(&data, options, &SilentReporter)
            .await
            .unwrap();
        let analysis = &built.analysis;
        assert_eq!(analysis.embedding_failures, total);
        assert_eq!(analysis.embeddings_pending, 0);
        let error = analysis.embedding_error.as_deref().unwrap();
        assert!(error.contains("503"), "{error}");

        is_down.store(false, Ordering::SeqCst);
        let mut built = build().await;
        built
            .embed_pending(&data, options, &SilentReporter)
            .await
            .unwrap();
        let analysis = &built.analysis;
        assert_eq!(analysis.symbols_embedded, total);
        assert_eq!(analysis.embedding_failures, 0);
        assert_eq!(analysis.embedding_error, None);
        let timing = analysis.timing.as_ref().unwrap();
        assert!(timing.embedding_generation_ms > 0.0);
        // Nothing left to do for the next one.
        assert_eq!(build().await.analysis.embeddings_pending, 0);
    }

    /// The index of a project with a function, whose embedding is left to the
    /// server at `base_url`.
    async fn index_without_vectors(dir: &Path, base_url: &str) -> BuiltIndex {
        let data = dir.join("data");
        let project = repository(dir).canonicalize().unwrap();
        std::fs::write(project.join("src/b.ts"), "export function b() {}").unwrap();
        let config = Some(crate::pending_embeddings::tests::config(base_url));
        let build = IndexBuild::prepare(&data, &project, config, BuildOptions::default()).await;
        let build = build.unwrap().embed_later();
        let built = build.run(&lock(&data, &project)).await.unwrap();
        let analysis = &built.analysis;
        assert!(analysis.symbols_total > 0);
        assert_eq!(analysis.embeddings_pending, analysis.symbols_total);
        built
    }

    /// #272: a store that takes no more writes does not take the account of
    /// the failures either; the run reports them all the same.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_store_that_takes_no_vectors_leaves_failures_and_not_work_for_later() {
        let (base_url, _) = crate::pending_embeddings::tests::fake_embedding_server().await;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let mut built = index_without_vectors(dir.path(), &base_url).await;

        let index = RepoRegistry::repo_db_path(&data, &built.info.id);
        let index = index.canonicalize().unwrap();
        make_read_only(&index, true);
        if std::fs::write(index.join("probe"), "").is_ok() {
            // The superuser writes everywhere.
            return;
        }
        built
            .embed_pending(&data, EmbedOptions::default(), &SilentReporter)
            .await
            .unwrap();
        make_read_only(&index, false);
        let analysis = &built.analysis;
        assert_eq!(analysis.embedding_failures, analysis.symbols_total);
        assert_eq!(analysis.embeddings_pending, 0);
        let error = analysis.embedding_error.as_deref().unwrap();
        assert!(error.contains("ermission denied"), "{error}");
    }

    /// #272: the reason named the request that had failed, and not why.
    #[tokio::test]
    async fn the_reason_for_missing_vectors_names_the_cause() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let nobody = format!("http://{}/v1", listener.local_addr().unwrap());
        drop(listener);
        let dir = tempfile::tempdir().unwrap();
        let mut built = index_without_vectors(dir.path(), &nobody).await;
        built
            .embed_pending(
                &dir.path().join("data"),
                EmbedOptions::default(),
                &SilentReporter,
            )
            .await
            .unwrap();
        let error = built.analysis.embedding_error.unwrap();
        assert!(error.contains(&nobody), "{error}");
        assert!(error.contains("refused"), "{error}");
    }

    /// Takes the right to write from the directories below `dir`, or gives it
    /// back.
    #[cfg(unix)]
    fn make_read_only(dir: &Path, read_only: bool) {
        use std::os::unix::fs::PermissionsExt;
        let mode = if read_only { 0o555 } else { 0o755 };
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                make_read_only(&entry.path(), read_only);
            }
        }
    }

    #[tokio::test]
    async fn a_cancelled_run_leaves_the_index_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let project = repository(dir.path()).canonicalize().unwrap();
        let options = BuildOptions {
            skip_embeddings: true,
            ..Default::default()
        };
        let lock = lock(&data, &project);
        let build = IndexBuild::prepare(&data, &project, None, options);
        let first = build.await.unwrap().run(&lock).await.unwrap();
        let build = IndexBuild::again(&data, &first.info).await.unwrap();
        let stopped = build.with_cancel(Arc::new(|| true)).run(&lock).await;
        assert!(stopped.err().unwrap().is_cancelled());
        let registry = RepoRegistry::load(&registry_path(&data)).unwrap();
        let info = registry.get(&first.info.id).unwrap();
        assert_eq!(info.analyzed_at, first.info.analyzed_at);
    }
}
