//! Brings the index a tool answers from up to date (#184).
//!
//! When files changed since the analysis ([`myceliums_core::RefreshNeed`]), a
//! tool call starts a refresh: a full analysis, built the way the index was
//! asked for. The call waits for it, but not longer than [`LONGEST_WAIT`], and
//! not at all when the last analysis took longer. Then it answers from the
//! previous index and says so; the refresh goes on, and a later call finds what
//! it built.
//!
//! * The analysis runs in a process of its own if the server was started with
//!   a way to do that ([`crate::ServeOptions::analyze_apart`]).
//! * One refresh per repository: calls that come meanwhile wait for the same.
//! * When another process is analyzing the repository, the refresh waits for it
//!   and looks again: several agents in one checkout do not repeat each
//!   other's work.
//! * A refresh that failed is not repeated for [`RETRY_AFTER`].
//! * A background embedding stops for it. What that stored carries over, and
//!   the symbols without a vector are embedded once the index has stayed the
//!   same for [`QUIET`] ([`embed_left_over`]), not after every edit.
//! * The first index of a new git worktree is built the same way
//!   ([`NewWorktree`]).

use crate::analysis::{Busy, RunningGuard};
use crate::embedding_jobs::{self, PendingJob};
use crate::server::AnalyzeApart;
use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use myceliums_core::analyzer::repo_id_from_path;
use myceliums_core::config::ProjectConfig;
use myceliums_core::{
    is_index_of_project, lock, BuildRecord, EmbedOptions, EmbeddingStats, Freshness, GraphService,
    IndexBuild, NewWorktree, RefreshNeed, RepoGraph, LONGEST_WAIT,
};
use myceliums_storage::{RepoInfo, RepoRegistry};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// A project whose analysis takes longer than this is refreshed only by
/// `analyze`: it would keep the machine busy for every question.
pub(crate) const LONGEST_REFRESH: Duration = Duration::from_secs(30);

/// How long a failed refresh is not repeated.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// How long an index has to stay the same before its symbols without a vector
/// are embedded.
const QUIET: Duration = match cfg!(test) {
    true => Duration::from_millis(500),
    false => Duration::from_secs(30),
};

/// What a refresh works on.
#[derive(Debug, Clone)]
pub(crate) enum Target {
    /// The index with this repository id.
    Index(String),
    /// The first index of a git worktree.
    Worktree(NewWorktree),
}

impl Target {
    pub(crate) fn repo_id(&self) -> String {
        match self {
            Target::Index(id) => id.clone(),
            Target::Worktree(worktree) => repo_id_from_path(&worktree.project),
        }
    }

    /// Its project; `info` describes its index if it has one.
    fn project<'a>(&'a self, info: Option<&'a RepoInfo>) -> Result<&'a Path> {
        match (info, self) {
            (Some(info), _) => Ok(info.path.as_ref()),
            (None, Target::Worktree(worktree)) => Ok(&worktree.project),
            (None, Target::Index(_)) => bail!(INDEX_DELETED),
        }
    }
}

const INDEX_DELETED: &str = "its index was deleted";

/// What became of a refresh by the time the answer is due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refreshed {
    /// It is done; it had begun at this time.
    Since(Instant),
    /// It has been running for this long and goes on.
    Running(Duration),
    /// It begins once another process is done with the index, which has been
    /// at it for longer than an answer waits.
    Blocked,
    /// It failed, for this reason.
    Failed(String),
}

/// A refresh of this process, running or ended.
struct Refresh {
    started: Instant,
    cancel: Arc<AtomicBool>,
    state: watch::Receiver<State>,
}

#[derive(Clone)]
enum State {
    Runs,
    /// Another process has had the repository for longer than an answer waits.
    Blocked,
    Ended {
        at: Instant,
        error: Option<String>,
    },
}

impl State {
    fn is_running(&self) -> bool {
        matches!(self, State::Runs)
    }
}

impl Refresh {
    /// Whether to start another one rather than to go by this one.
    fn is_over(&self) -> bool {
        match &*self.state.borrow() {
            State::Ended { at, error } => error.is_none() || at.elapsed() >= RETRY_AFTER,
            State::Runs | State::Blocked => false,
        }
    }
}

/// How often a refresh lets another process go first.
const ATTEMPTS: usize = 3;

/// How to analyze in a process of its own, if the server was told.
static ANALYZE_APART: OnceLock<AnalyzeApart> = OnceLock::new();

/// Refreshes run the way `analyze_apart` does it, from now on.
pub(crate) fn analyze_apart_with(analyze_apart: Option<AnalyzeApart>) {
    if let Some(analyze_apart) = analyze_apart {
        ANALYZE_APART.get_or_init(|| analyze_apart);
    }
}

/// The last refresh of every repository, by id.
static REFRESHES: LazyLock<Mutex<HashMap<String, Refresh>>> = LazyLock::new(Default::default);

fn refreshes() -> MutexGuard<'static, HashMap<String, Refresh>> {
    REFRESHES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Refreshes `target`, or joins the refresh of it that is running, and waits as
/// long as an answer may. `time` is what the analysis is expected to take.
pub(crate) async fn refresh(
    target: Target,
    service: &Arc<GraphService>,
    time: Duration,
) -> Refreshed {
    let (started, mut state) = {
        let mut refreshes = refreshes();
        let id = target.repo_id();
        if refreshes.get(&id).is_none_or(Refresh::is_over) {
            refreshes.insert(id.clone(), start(target, service.clone()));
        }
        let refresh = &refreshes[&id];
        (refresh.started, refresh.state.clone())
    };
    let wait = match time <= LONGEST_WAIT {
        // Whoever asks later does not wait longer.
        true => LONGEST_WAIT.saturating_sub(started.elapsed()),
        false => Duration::ZERO,
    };
    let decided = state.wait_for(|state| !state.is_running());
    let decided = tokio::time::timeout(wait, decided).await;
    match decided.map(|state| state.map(|state| state.clone())) {
        Err(_) => Refreshed::Running(started.elapsed()),
        Ok(Err(_)) => Refreshed::Failed("it broke off; see the server's log".to_string()),
        Ok(Ok(State::Ended { error: None, .. })) => Refreshed::Since(started),
        Ok(Ok(State::Ended { error, .. })) => Refreshed::Failed(error.unwrap_or_default()),
        Ok(Ok(State::Runs | State::Blocked)) => Refreshed::Blocked,
    }
}

/// Waits until no refresh of `repo_id` runs in this process: `analyze` and
/// `delete` need the repository for themselves. One that waits for another
/// process does not have it either.
pub(crate) async fn wait_until_done(repo_id: &str) {
    let state = refreshes().get(repo_id).map(|r| r.state.clone());
    if let Some(mut state) = state {
        let _ = state.wait_for(|state| !state.is_running()).await;
    }
}

/// Stops every refresh of this process: the server stopped serving. The
/// indexes stay as they are.
pub(crate) fn stop_all() {
    for refresh in refreshes().values() {
        refresh.cancel.store(true, Ordering::SeqCst);
    }
}

fn start(target: Target, service: Arc<GraphService>) -> Refresh {
    let (send, state) = watch::channel(State::Runs);
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let result = runtime.block_on(bring_up_to_date(&target, service, stop, &send));
        let error = result.err().map(|e| {
            let error = format!("{e:#}");
            tracing::warn!("cannot refresh {}: {error}", target.repo_id());
            // It becomes part of a line.
            error.lines().next().unwrap_or_default().to_string()
        });
        let at = Instant::now();
        send.send_replace(State::Ended { at, error });
    });
    Refresh {
        started: Instant::now(),
        cancel,
        state,
    }
}

async fn bring_up_to_date(
    target: &Target,
    service: Arc<GraphService>,
    cancel: Arc<AtomicBool>,
    state: &watch::Sender<State>,
) -> Result<()> {
    let repo_id = target.repo_id();
    let registry_path = service.data_dir().join("repos.json");
    let begun = chrono::Utc::now();
    for _ in 0..ATTEMPTS {
        let guard = claim(&service, &repo_id, &cancel, state).await?;
        let registry = RepoRegistry::load(&registry_path)?;
        let info = registry.get(&repo_id);
        if info.is_some() {
            // Another process may have done it while this one waited.
            let graph = service.graph_in(&registry, &repo_id).await?;
            if let (_, RefreshNeed::Nothing) = state_of(&graph).await? {
                return Ok(());
            }
        }
        let Some(analyze_apart) = ANALYZE_APART.get() else {
            return analyze_here(target, info, service, cancel, guard).await;
        };
        // The process that analyzes takes the repository itself.
        drop(guard);
        analyze_apart(target.project(info)?, &cancel)?;
        let registry = RepoRegistry::load(&registry_path)?;
        let info = registry.get(&repo_id);
        if info.is_some_and(|info| is_analyzed_since(info, begun)) {
            service.invalidate(&repo_id);
            embedding_jobs::forget(&repo_id);
            return Ok(());
        }
        // Somebody else was faster and has the repository now.
    }
    bail!("other processes keep analyzing the project")
}

fn is_analyzed_since(info: &RepoInfo, time: DateTime<Utc>) -> bool {
    DateTime::parse_from_rfc3339(&info.analyzed_at).is_ok_and(|at| at >= time)
}

/// The refresh in this process.
async fn analyze_here(
    target: &Target,
    info: Option<&RepoInfo>,
    service: Arc<GraphService>,
    cancel: Arc<AtomicBool>,
    guard: RunningGuard,
) -> Result<()> {
    let data_dir = service.data_dir().to_path_buf();
    let build = match (info, target) {
        (None, Target::Worktree(worktree)) => {
            IndexBuild::of_new_worktree(&data_dir, worktree).await?
        }
        (Some(info), _) => IndexBuild::again(&data_dir, info).await?,
        (None, Target::Index(_)) => bail!(INDEX_DELETED),
    };
    build
        .embed_later()
        .with_service(service)
        .with_cancel(Arc::new(move || cancel.load(Ordering::SeqCst)))
        .run(guard.lock())
        .await?;
    drop(guard);
    embedding_jobs::forget(&target.repo_id());
    if let Target::Worktree(_) = target {
        // Where worktrees come, others have gone.
        if let Err(e) = myceliums_core::remove_indexes_of_gone_worktrees(&data_dir).await {
            tracing::warn!("cannot remove the indexes of worktrees that are gone: {e}");
        }
    }
    Ok(())
}

/// The repository for this refresh alone, once whoever has it is done.
async fn claim(
    service: &GraphService,
    repo_id: &str,
    cancel: &AtomicBool,
    state: &watch::Sender<State>,
) -> Result<RunningGuard> {
    let data_dir = service.data_dir();
    loop {
        if cancel.load(Ordering::SeqCst) {
            bail!("the server stopped");
        }
        embedding_jobs::cancel(repo_id);
        match RunningGuard::acquire(data_dir, repo_id) {
            Ok(guard) => {
                state.send_replace(State::Runs);
                return Ok(guard);
            }
            Err(Busy::Failed(e)) => bail!("{}", e.message()),
            Err(Busy::Running(_)) => {
                if lock::held_for(data_dir, repo_id).is_some_and(|time| time >= LONGEST_WAIT) {
                    state.send_replace(State::Blocked);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

/// How current `graph` is, and what it needs.
pub(crate) async fn state_of(
    graph: &RepoGraph<'_>,
) -> myceliums_core::error::Result<(Freshness, RefreshNeed)> {
    let (files, store) = (graph.files().await?.shared(), graph.store());
    let freshness = Freshness::of(graph.info(), files, &store).await;
    let need = RefreshNeed::of(graph.info(), &freshness, &store).await;
    Ok((freshness, need))
}

/// The symbols without a vector in the index of a repository.
struct LeftOver {
    /// Tells this index from the ones before and after it.
    analyzed_at: String,
    /// When the model gets them, if there are any for it.
    embedded_from: Option<Instant>,
}

/// What this process found out about every repository it was asked about, by
/// id.
static LEFT_OVER: LazyLock<Mutex<HashMap<String, LeftOver>>> = LazyLock::new(Default::default);

fn left_over() -> MutexGuard<'static, HashMap<String, LeftOver>> {
    LEFT_OVER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Has the symbols of `graph` without a vector embedded in the background, once
/// this has been the index for [`QUIET`]. A refresh leaves some, and so do a
/// `myc` command, which does not wait for the model, and a server that stopped.
/// Looks at every index once.
pub(crate) async fn embed_left_over(service: &Arc<GraphService>, graph: &RepoGraph<'_>) {
    let id = graph.repo_id().to_string();
    let analyzed_at = graph.info().analyzed_at.clone();
    let is_known = left_over()
        .get(&id)
        .is_some_and(|known| known.analyzed_at == analyzed_at);
    if is_known {
        return;
    }
    let left = left_to_embed(graph).await.unwrap_or_else(|e| {
        tracing::warn!("cannot tell which symbols of {id} have no vector: {e:#}");
        None
    });
    let embedded_from = left.as_ref().map(|_| Instant::now() + QUIET);
    let entry = LeftOver {
        analyzed_at: analyzed_at.clone(),
        embedded_from,
    };
    let previous = left_over().insert(id.clone(), entry);
    // Asked at the same time as another question.
    let is_double = previous.is_some_and(|known| known.analyzed_at == analyzed_at);
    let Some(left) = left.filter(|_| !is_double) else {
        return;
    };
    let service = service.clone();
    tokio::spawn(async move {
        tokio::time::sleep(QUIET).await;
        let Ok(guard) = RunningGuard::acquire(service.data_dir(), &id) else {
            // Somebody else has the repository. The next question looks again.
            left_over().remove(&id);
            return;
        };
        let registry = RepoRegistry::load(&service.data_dir().join("repos.json"));
        let is_same = registry.is_ok_and(|registry| {
            let info = registry.get(&id);
            info.is_some_and(|info| info.analyzed_at == analyzed_at)
        });
        if is_same {
            embedding_jobs::start(PendingJob {
                db_path: RepoRegistry::repo_db_path(service.data_dir(), &id),
                repo_id: id,
                model: left.model,
                pending: left.count,
                options: left.options,
                service,
                guard,
            });
        }
    });
}

/// Whether the symbols of `repo_id` without a vector are embedded soon, without
/// being asked.
pub(crate) fn embeds_soon(repo_id: &str) -> bool {
    let from = left_over().get(repo_id).and_then(|left| left.embedded_from);
    from.is_some_and(|from| from > Instant::now())
}

/// Symbols that wait for the model.
struct Left {
    count: usize,
    model: String,
    options: EmbedOptions,
}

/// The symbols of `graph` that wait for the model, unless the project does not
/// want them embedded, or not without being asked.
async fn left_to_embed(graph: &RepoGraph<'_>) -> Result<Option<Left>> {
    let (info, store) = (graph.info(), graph.store());
    let Some(stats) = EmbeddingStats::load(&store).await? else {
        return Ok(None);
    };
    let count = stats.symbols_total.saturating_sub(stats.symbols_embedded);
    // Those the model refused wait for the next `analyze`.
    if count <= stats.embedding_failures || !is_index_of_project(info) {
        return Ok(None);
    }
    let config = ProjectConfig::of_project(info.path.as_ref())?;
    let is_automatic = config.as_ref().is_none_or(|c| c.analysis.auto_refresh);
    let is_wanted = !BuildRecord::load(&store).await?.options.skip_embeddings;
    if !is_automatic || !is_wanted {
        return Ok(None);
    }
    Ok(Some(Left {
        count,
        model: myceliums_core::index_embedding_meta(&store).await?.model,
        options: crate::analysis::embed_options(config.as_ref()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use myceliums_core::config::CONFIG_FILENAME;
    use myceliums_core::{AnalysisLock, BuildOptions, LockOutcome};
    use std::path::PathBuf;

    const SOON: Duration = Duration::from_secs(1);

    /// A project with an index, in a data directory of its own.
    struct Project {
        path: PathBuf,
        id: String,
        service: Arc<GraphService>,
        _dir: tempfile::TempDir,
    }

    impl Project {
        /// With `config` in its `.myceliums.toml`.
        async fn with(config: &str, options: BuildOptions) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().canonicalize().unwrap().join("project");
            std::fs::create_dir_all(&path).unwrap();
            let project = Self {
                id: repo_id_from_path(&path),
                service: Arc::new(GraphService::new(dir.path().join("data"))),
                path,
                _dir: dir,
            };
            project.write(CONFIG_FILENAME, config);
            project.write("a.ts", "export function first() {}\n");
            let config = ProjectConfig::of_project(&project.path).unwrap();
            IndexBuild::prepare(project.data_dir(), &project.path, config, options)
                .await
                .unwrap()
                .embed_later()
                .run(&project.lock())
                .await
                .unwrap();
            project
        }

        async fn without_vectors() -> Self {
            let options = BuildOptions {
                skip_embeddings: true,
                ..Default::default()
            };
            Self::with("", options).await
        }

        fn data_dir(&self) -> &std::path::Path {
            self.service.data_dir()
        }

        fn write(&self, name: &str, content: &str) {
            std::fs::write(self.path.join(name), content).unwrap();
        }

        /// The repository's lock, as another process holds it.
        fn lock(&self) -> AnalysisLock {
            match AnalysisLock::acquire(self.data_dir(), &self.id).unwrap() {
                LockOutcome::Acquired(lock) => lock,
                LockOutcome::AlreadyRunning { pid } => panic!("process {pid} has it"),
            }
        }

        async fn refresh(&self, expected: Duration) -> Refreshed {
            refresh(Target::Index(self.id.clone()), &self.service, expected).await
        }

        /// The functions in the index.
        async fn functions(&self) -> Vec<String> {
            let graph = self.service.graph(&self.id).await.unwrap();
            let symbols = graph.symbols().await.unwrap();
            let mut names: Vec<String> = symbols.iter().map(|s| s.name.clone()).collect();
            names.sort();
            names
        }

        /// Asks a question, as far as embedding is concerned.
        async fn ask(&self) {
            let graph = self.service.graph(&self.id).await.unwrap();
            embed_left_over(&self.service, &graph).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn questions_at_the_same_time_share_a_refresh() {
        let project = Project::without_vectors().await;
        project.write("b.ts", "export function second() {}\n");
        let (one, other) = tokio::join!(project.refresh(SOON), project.refresh(SOON));
        assert!(matches!(one, Refreshed::Since(_)), "{one:?}");
        assert_eq!(one, other);
        assert_eq!(project.functions().await, ["first", "second"]);

        project.write("b.ts", "export function third() {}\n");
        assert_ne!(project.refresh(SOON).await, one, "a new one");
        assert_eq!(project.functions().await, ["first", "third"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refresh_waits_for_the_process_that_has_the_repository() {
        let project = Project::without_vectors().await;
        project.write("b.ts", "export function second() {}\n");
        let lock = project.lock();
        let release = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(project.functions().await, ["first"], "not without the lock");
            drop(lock);
        };
        let (refreshed, ()) = tokio::join!(project.refresh(SOON), release);
        assert!(matches!(refreshed, Refreshed::Since(_)), "{refreshed:?}");
        assert_eq!(project.functions().await, ["first", "second"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nobody_waits_for_a_long_refresh() {
        let project = Project::without_vectors().await;
        project.write("b.ts", "export function second() {}\n");
        let lock = project.lock();
        let refreshed = project.refresh(LONGEST_WAIT + SOON).await;
        assert!(matches!(refreshed, Refreshed::Running(_)), "{refreshed:?}");
        drop(lock);
        wait_until_done(&project.id).await;
        assert_eq!(project.functions().await, ["first", "second"]);
    }

    /// As when it runs the model for a first index.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nobody_waits_for_a_process_that_needs_long() {
        let project = Project::without_vectors().await;
        project.write("b.ts", "export function second() {}\n");
        let lock = project.lock();
        let file = std::fs::File::options()
            .write(true)
            .open(lock::lock_path(project.data_dir(), &project.id))
            .unwrap();
        let long_ago = std::time::SystemTime::now() - LONGEST_WAIT;
        file.set_modified(long_ago).unwrap();
        assert_eq!(project.refresh(SOON).await, Refreshed::Blocked);
        // `analyze` finds out who has it.
        wait_until_done(&project.id).await;
        assert_eq!(project.functions().await, ["first"]);

        drop(lock);
        while !matches!(project.refresh(SOON).await, Refreshed::Since(_)) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(project.functions().await, ["first", "second"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refresh_that_failed_is_not_repeated_at_once() {
        let project = Project::without_vectors().await;
        project.write(CONFIG_FILENAME, "[analysis\n");
        let failed = project.refresh(SOON).await;
        assert!(matches!(failed, Refreshed::Failed(_)), "{failed:?}");
        assert_eq!(project.functions().await, ["first"]);
        project.write(CONFIG_FILENAME, "");
        assert_eq!(project.refresh(SOON).await, failed);
    }

    /// A model that nobody serves: a job that starts is seen, and fails.
    const NO_MODEL: &str = "[embedding]\nprovider = \"openai-compatible\"\nmodel = \"none\"\n\
                            base_url = \"http://127.0.0.1:9/v1\"\ndim = 8\n";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_a_refresh_leaves_is_embedded_once_the_index_stays_the_same() {
        let project = Project::with(NO_MODEL, BuildOptions::default()).await;
        // Two questions, one look.
        tokio::join!(project.ask(), project.ask());
        assert!(embeds_soon(&project.id));
        project.write("b.ts", "export function second() {}\n");
        assert!(matches!(project.refresh(SOON).await, Refreshed::Since(_)));
        assert!(embedding_jobs::job(&project.id).is_none(), "too early");
        project.ask().await;
        let job = loop {
            match embedding_jobs::job(&project.id) {
                Some(job) => break job,
                None => tokio::time::sleep(QUIET / 10).await,
            }
        };
        assert_eq!(job.total, 2, "of the new index");
        assert!(!embeds_soon(&project.id));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_is_left_is_looked_at_again_when_somebody_else_was_busy() {
        let project = Project::with(NO_MODEL, BuildOptions::default()).await;
        let lock = project.lock();
        project.ask().await;
        assert!(embeds_soon(&project.id));
        tokio::time::sleep(QUIET * 2).await;
        assert!(embedding_jobs::job(&project.id).is_none());
        assert!(!embeds_soon(&project.id));
        drop(lock);
        project.ask().await;
        assert!(embeds_soon(&project.id));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nothing_is_embedded_in_a_project_that_does_not_want_it() {
        let config = format!("[analysis]\nauto_refresh = false\n{NO_MODEL}");
        let by_configuration = Project::with(&config, BuildOptions::default()).await;
        let by_option = Project::without_vectors().await;
        for project in [&by_configuration, &by_option] {
            project.ask().await;
            assert!(!embeds_soon(&project.id));
        }
        tokio::time::sleep(QUIET * 2).await;
        for project in [&by_configuration, &by_option] {
            assert!(embedding_jobs::job(&project.id).is_none());
        }
    }
}
