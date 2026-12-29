//! `myc analyze`.

use crate::progress::{IndicatifReporter, PlainReporter};
use crate::repo::{data_dir, registry_path};
use anyhow::{Context, Result};
use myceliums_core::analyzer;
use myceliums_core::cache::{self, CacheDecision};
use myceliums_core::config::{self, ProjectConfig};
use myceliums_core::progress::ProgressReporter;
use myceliums_core::{
    AnalysisLock, BuildOptions, BuiltIndex, CheckoutIndex, EmbedOptions, EmbeddingStats,
    IndexBuild, LockOutcome, NewWorktree,
};
use myceliums_storage::{RepoInfo, RepoRegistry, Store};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Check if a path is a dangerous ancestor (/, /Users, /home, drive roots).
fn is_dangerous_ancestor(path: &Path) -> bool {
    // Root directories that should never be indexed
    let dangerous = ["/", "/Users", "/home"];
    for ancestor in &dangerous {
        if path.as_os_str() == *ancestor {
            return true;
        }
    }

    // On Windows, check for drive roots (C:\, D:\, etc.)
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            // Drive root pattern: "C:\", "D:\", etc.
            if s.len() == 3 && s.chars().nth(1) == Some(':') && s.ends_with('\\') {
                return true;
            }
        }
    }

    false
}

/// Check if a target path is a problematic parent of home directory.
/// This catches attempts to analyze /Users, /home, or root on systems
/// where home is a subdirectory.
fn is_home_ancestor(target: &Path, home: &Path) -> bool {
    // Check if target is an ancestor of home (e.g., /Users when home is /Users/marc)
    match home.strip_prefix(target) {
        Ok(_) => target != home, // target is an ancestor of home (but not home itself)
        Err(_) => false,
    }
}

pub(crate) fn check_session_safeguards(path: &Path, no_git_check: bool) -> Result<()> {
    // Fail closed: if canonicalize fails, refuse the operation rather than proceeding
    let abs_path = std::fs::canonicalize(path).with_context(|| {
        format!(
            "Could not canonicalize path: {}. This may indicate a symlink loop or permission issue. Use --no-git-check if you are certain this is safe.",
            path.display()
        )
    })?;

    // Home directory guard — enhanced
    if let Some(home) = dirs::home_dir() {
        if let Ok(canonical_home) = std::fs::canonicalize(&home) {
            // Refuse exact home directory
            if abs_path == canonical_home {
                anyhow::bail!(
                    "Refusing to analyze home directory (~). \
                     This would index hundreds of thousands of files and consume \
                     excessive CPU and memory. Specify a project directory instead:\n\n  \
                     myc analyze ./my-project"
                );
            }

            // Refuse ancestors of home (/, /Users, /home, drive roots)
            if is_home_ancestor(&abs_path, &canonical_home) {
                anyhow::bail!(
                    "Refusing to analyze parent directory of home (~). \
                     Path: {} would index your entire home directory and more. \
                     Specify a project directory instead:\n\n  \
                     myc analyze ./my-project",
                    abs_path.display()
                );
            }

            // Refuse known dangerous ancestors
            if is_dangerous_ancestor(&abs_path) {
                anyhow::bail!(
                    "Refusing to analyze system root or shared user directory: {}. \
                     This would consume excessive resources. \
                     Specify a project directory instead:\n\n  \
                     myc analyze ./my-project",
                    abs_path.display()
                );
            }
        }
    }

    // Git repository guard
    if !no_git_check && !abs_path.join(".git").exists() {
        anyhow::bail!(
            "No .git directory found at {}. \
             Myceliums is designed for git repositories. \
             Use --no-git-check to override.",
            abs_path.display()
        );
    }

    Ok(())
}

/// How an analysis run treats embedding coverage.
///
/// Embedding behaviour is two decisions that must travel together: whether to
/// generate vectors at all, and whether an incompletely embedded index is a
/// failure. Passing them as two independent `bool` arguments is what let the
/// session bootstrap silently drop `--strict-embeddings` (#51) — a single value
/// makes the combination explicit at every call site and unrepresentable in
/// contradictory states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmbeddingPolicy {
    /// Generate embeddings; a partial index is reported but tolerated.
    Embed,
    /// Generate embeddings and fail the run if the index is not complete.
    EmbedStrict,
    /// Do not generate embeddings at all (fast path; no vectors are written).
    Skip,
}

impl EmbeddingPolicy {
    /// Resolve the CLI flags into a policy.
    ///
    /// `--skip-embeddings` and `--strict-embeddings` are mutually exclusive
    /// (clap rejects the combination), so skipping always wins here.
    pub(crate) fn from_flags(skip_embeddings: bool, strict_embeddings: bool) -> Self {
        match (skip_embeddings, strict_embeddings) {
            (true, _) => Self::Skip,
            (false, true) => Self::EmbedStrict,
            (false, false) => Self::Embed,
        }
    }

    /// The policy for a session bootstrap run.
    ///
    /// Session startup skips embeddings for speed by default, but
    /// `--strict-embeddings` opts into the slower, verified path. This is the
    /// single place that decision is made, so the session command cannot drift
    /// back into ignoring the flag (#51).
    pub(crate) fn for_session(strict_embeddings: bool) -> Self {
        if strict_embeddings {
            Self::EmbedStrict
        } else {
            Self::Skip
        }
    }

    /// Whether embedding generation is bypassed entirely.
    fn skips_embeddings(self) -> bool {
        matches!(self, Self::Skip)
    }

    /// Whether an incompletely embedded index should fail the run.
    pub(crate) fn is_strict(self) -> bool {
        matches!(self, Self::EmbedStrict)
    }
}

/// What to tell the user before a run embeds every symbol from scratch — no
/// previous index of this embedder to take vectors from: the model, that a
/// first index takes the longest (and later runs reuse unchanged vectors),
/// the one-time download when the weights are not cached, and the fast
/// option (#157). When `other_checkouts` have embedded the project already:
/// whose vectors it takes (#184). `None` when the previous vectors carry over.
fn first_index_notice(
    section: &myceliums_core::config::EmbeddingSection,
    previous: Option<&myceliums_core::PreviousVectors>,
    other_checkouts: &[CheckoutIndex],
) -> Option<String> {
    use myceliums_core::{embedding_model_spec, local_model_cached, IndexEmbeddingMeta};
    let configured = IndexEmbeddingMeta::from_config(section).ok()?;
    if previous.is_some_and(|p| p.meta().fingerprint() == configured.fingerprint()) {
        return None;
    }
    if let Some(index) = other_checkouts.first() {
        return Some(format!(
            "Taking the vectors of unchanged symbols from the index of {}; only the others \
             are embedded.",
            index.checkout().display()
        ));
    }
    let mut notice = format!(
        "Embedding every symbol with {}{}: a first index takes the longest; later runs \
         reuse the vectors of unchanged symbols.",
        configured.model,
        if configured.chunking.is_some() {
            " (long symbols in several chunks)"
        } else {
            ""
        }
    );
    if configured.provider == "local" {
        if let Some(spec) = embedding_model_spec(&configured.model) {
            if !local_model_cached(spec.id) {
                notice.push_str(&format!(
                    " The model is downloaded once (about {} MB).",
                    spec.download_mb
                ));
            }
        }
        if configured.model != "multilingual-e5-small" {
            notice.push_str(
                " For a faster first index, set `model = \"multilingual-e5-small\"` and \
                 `chunking = false` in the [embedding] section of .myceliums.toml.",
            );
        }
    }
    Some(notice)
}

/// Why the vectors of the index at `db_path` are not those a run that embeds
/// would leave: the project at `root` configures another embedder than the
/// index records, or symbols still lack a vector, as after a refresh that did
/// not wait for the model (#184). `None` when they are, or when the index is
/// one without vectors. Best effort: anything unreadable is `None`, and the
/// usual freshness check decides.
async fn outdated_vectors(root: &Path, db_path: &Path, repo_id: &str) -> Option<String> {
    use myceliums_core::{EmbeddingStats, IndexEmbeddingMeta};
    let section = match ProjectConfig::of_project(root).ok()? {
        Some(config) => config.embedding,
        None => Default::default(),
    };
    let configured = IndexEmbeddingMeta::from_config(&section).ok()?;
    let store = Store::open_existing(db_path, repo_id).await.ok()?;
    let json = store
        .get_index_meta(IndexEmbeddingMeta::META_KEY)
        .await
        .ok()??;
    let recorded: IndexEmbeddingMeta = serde_json::from_str(&json).ok()?;
    if recorded.fingerprint() != configured.fingerprint() {
        return Some(format!(
            "the index was embedded with {} (template {}), the configuration asks for {} (template {})",
            recorded.identity(),
            recorded.text_version,
            configured.identity(),
            configured.text_version
        ));
    }
    let stats = EmbeddingStats::load(&store).await.ok()??;
    // What the model failed to embed is left to `--force`.
    let pending = stats.symbols_total.saturating_sub(stats.symbols_embedded);
    (pending > stats.embedding_failures).then(|| format!("{pending} symbols have no vector yet"))
}

/// Why the index `info` describes cannot be used as it is, or how current it
/// is when it can.
async fn reusable(
    info: &RepoInfo,
    max_age_minutes: u64,
    embedding_policy: EmbeddingPolicy,
) -> Result<myceliums_core::Freshness, String> {
    let db_path = RepoRegistry::repo_db_path(&data_dir(), &info.id);
    // Registered, but the index directory is gone: nothing to reuse.
    if !db_path.is_dir() {
        return Err(format!("the index {} is missing", db_path.display()));
    }
    if !embedding_policy.skips_embeddings() {
        let root = Path::new(&info.path);
        if let Some(reason) = outdated_vectors(root, &db_path, &info.id).await {
            return Err(reason);
        }
    }
    match cache::check_cache(info, &data_dir(), max_age_minutes).await {
        CacheDecision::UseCached { freshness, .. } => Ok(freshness),
        CacheDecision::ReanalyzeNeeded { reason } => Err(reason),
    }
}

pub(crate) async fn cmd_analyze(
    path: &Path,
    force: bool,
    max_age_minutes: u64,
    embedding_policy: EmbeddingPolicy,
    skip_communities: bool,
    scip: &[PathBuf],
) -> Result<()> {
    let abs_path = std::fs::canonicalize(path)
        .with_context(|| format!("Path does not exist: {}", path.display()))?;
    let scip: Vec<PathBuf> = scip
        .iter()
        .map(|index| {
            std::fs::canonicalize(index)
                .with_context(|| format!("SCIP index does not exist: {}", index.display()))
        })
        .collect::<Result<_>>()?;

    let repo_id = analyzer::repo_id_from_path(&abs_path);
    RepoRegistry::validate_repo_id(&repo_id)?;
    let repo_name = analyzer::repo_name_from_path(&abs_path);

    // Cache check: skip re-analysis if cache is fresh (unless --force, or an
    // index is given that the cached analysis may not have read)
    let registry = RepoRegistry::load(&registry_path())?;
    if let Some(info) = registry.get(&repo_id).filter(|_| !force && scip.is_empty()) {
        match reusable(info, max_age_minutes, embedding_policy).await {
            Ok(freshness) => {
                println!("Using cached analysis for {} ({})", repo_name, repo_id);
                println!("  Reason: {}", freshness.line(REFRESH_ADVICE));
                println!("  Analyzed at: {}", info.analyzed_at);
                println!(
                    "  Symbols: {}, Files: {}",
                    info.symbol_count, info.file_count
                );
                println!();
                println!("Use --force to re-analyze.");
                // Reusing a cached index must not weaken the strict
                // contract: verify the *stored* accounting instead of
                // returning success without ever checking coverage.
                let db_path = RepoRegistry::repo_db_path(&data_dir(), &repo_id);
                if embedding_policy.is_strict() {
                    enforce_strict_embeddings(&db_path, &repo_id).await?;
                } else if !embedding_policy.skips_embeddings() {
                    let store = Store::open_existing(&db_path, &repo_id).await?;
                    let stats = EmbeddingStats::load(&store).await?;
                    if let Some(warning) = stats.and_then(|stats| stats.partial_index_warning()) {
                        eprintln!("  ⚠ {warning}; --force embeds them");
                    }
                }
                return Ok(());
            }
            Err(reason) => println!("Re-analysis needed: {reason}"),
        }
    }

    // Acquire analysis lock — prevents concurrent indexing of the same repo
    let lock = match AnalysisLock::acquire(&data_dir(), &repo_id)? {
        LockOutcome::Acquired(lock) => lock,
        LockOutcome::AlreadyRunning { pid } => {
            println!(
                "Analysis already in progress for {} (PID {}). Skipping.",
                repo_name, pid
            );
            return Ok(());
        }
    };

    let config = ProjectConfig::of_project(&abs_path)?;
    if config.is_some() {
        let config_path = abs_path.join(config::CONFIG_FILENAME);
        println!("Using config from {}", config_path.display());
    }
    let embedding = config.as_ref().map(|config| config.embedding.clone());
    let embed_options = config
        .as_ref()
        .map(|config| &config.analysis)
        .map(|a| EmbedOptions::new(a.embedding_batch_size, a.embedding_batch_tokens))
        .unwrap_or_default();
    let options = BuildOptions {
        skip_embeddings: embedding_policy.skips_embeddings(),
        skip_communities,
        scip,
    };
    let build = IndexBuild::prepare(&data_dir(), &abs_path, config, options).await?;
    if !is_terminal() {
        println!("Analyzing {} ...", abs_path.display());
    }
    if !embedding_policy.skips_embeddings() {
        let embedding = embedding.unwrap_or_default();
        let (previous, others) = (build.previous_vectors(), build.other_checkouts());
        if let Some(notice) = first_index_notice(&embedding, previous, others) {
            println!("{notice}");
        }
    }
    // The model can take hours: the graph is of use before, and what is
    // embedded by the time somebody interrupts this is not lost (#243).
    let build = build.embed_later().with_progress(progress_reporter());
    let mut built = build.run(&lock).await?;
    if built.analysis.embeddings_pending > 0 {
        println!(
            "The graph is ready to use. Embedding {} symbols for the search by meaning; if this \
             is interrupted, the next `myc analyze` goes on from there.",
            built.analysis.embeddings_pending
        );
        built
            .embed_pending(&data_dir(), embed_options, &*progress_reporter())
            .await?;
    }
    print_built(&built, embedding_policy.skips_embeddings());

    // Strict mode (CI): a partial index is a build failure, not a warning.
    if embedding_policy.is_strict() {
        check_full_coverage(&built.analysis.embedding_stats())?;
    }
    Ok(())
}

/// Fails when a symbol of the new index has no vector, whatever the reason: a
/// count of failures that misses one must not let a build pass (#272).
fn check_full_coverage(stats: &EmbeddingStats) -> Result<()> {
    if stats.is_partial() {
        anyhow::bail!(
            "strict-embeddings: {} of {} symbols failed to embed; the index is \
             partial and would silently degrade search",
            stats.symbols_total - stats.symbols_embedded,
            stats.symbols_total
        );
    }
    Ok(())
}

/// What brings an index up to date that this program does not.
pub(crate) const REFRESH_ADVICE: &str = "run `myc analyze` to refresh";

/// `myc analyze --automatic`, which the SessionStart hook and the MCP server run
/// ([`super::detached_analysis`]): brings the project's index up to date, or
/// builds the first one, the way that takes the least. What the model has to
/// embed is left to the MCP server, which does so while nobody waits (#184).
pub(crate) async fn cmd_analyze_unasked(path: &Path) -> Result<()> {
    let project = std::fs::canonicalize(path)
        .with_context(|| format!("Path does not exist: {}", path.display()))?;
    let repo_id = analyzer::repo_id_from_path(&project);
    RepoRegistry::validate_repo_id(&repo_id)?;
    let data_dir = data_dir();
    let LockOutcome::Acquired(lock) = AnalysisLock::acquire(&data_dir, &repo_id)? else {
        println!("Analysis already in progress for {repo_id}. Skipping.");
        return Ok(());
    };
    let registry = RepoRegistry::load(&registry_path())?;
    let indexed = registry.get(&repo_id);
    let worktree = NewWorktree::around(&registry, &project).filter(|new| new.project == project);
    let (build, skips_embeddings) = match (indexed, worktree) {
        (Some(info), _) => (IndexBuild::again(&data_dir, info).await?, false),
        (None, Some(new)) => (IndexBuild::of_new_worktree(&data_dir, &new).await?, false),
        (None, None) => {
            let config = ProjectConfig::of_project(&project)?;
            let options = BuildOptions {
                skip_embeddings: true,
                ..Default::default()
            };
            let build = IndexBuild::prepare(&data_dir, &project, config, options);
            (build.await?, true)
        }
    };
    let build = build.embed_later().with_progress(progress_reporter());
    print_built(&build.run(&lock).await?, skips_embeddings);
    if let Err(e) = myceliums_core::remove_indexes_of_gone_worktrees(&data_dir).await {
        eprintln!("Cannot remove the indexes of worktrees that are gone: {e}");
    }
    Ok(())
}

fn is_terminal() -> bool {
    std::io::IsTerminal::is_terminal(&std::io::stderr())
}

/// Progress on stderr, so that stdout stays clean for hooks.
fn progress_reporter() -> Arc<dyn ProgressReporter> {
    if is_terminal() {
        Arc::new(IndicatifReporter::new())
    } else {
        Arc::new(PlainReporter::default())
    }
}

fn print_built(built: &BuiltIndex, skips_embeddings: bool) {
    let result = &built.analysis;
    println!("  Symbols:       {}", result.symbol_count);
    println!("  Files:         {}", result.file_count);
    println!("  Relationships: {}", result.relationship_count);
    // How many call sites got an edge, and why the others did not (#139).
    println!("  Calls:         {}", result.call_resolution.summary());
    if let Some(scip) = result.scip.summary() {
        println!("  SCIP:          {scip}");
    }
    if let Some(skipped) = result.skip_summary() {
        println!("  Skipped:       {skipped}; limits: [analysis] in .myceliums.toml");
    }
    let origins = vector_origins(result);
    if skips_embeddings {
        println!(
            "  Embeddings:    {} (skipped{origins}; {}/{} symbols have a vector)",
            result.embedding_count, result.symbols_embedded, result.symbols_total
        );
    } else {
        println!(
            "  Embeddings:    {} ({}/{} symbols{origins})",
            result.embedding_count, result.symbols_embedded, result.symbols_total
        );
        if let Some(warning) = embedding_warning(result) {
            // Impossible to miss: a partial index degrades search silently, so
            // shout about it here.
            eprintln!("  ⚠ {warning}");
        }
    }
    if result.mentions_count > 0 {
        println!("  Mentions:      {}", result.mentions_count);
    }
    println!(
        "  Communities:   {} ({})",
        built.communities, built.community_status.state
    );
    if let Some(notice) = built.community_status.notice() {
        eprintln!("  ⚠ {notice}");
    }
    println!("  Processes:     {}", built.processes);
    if let Some(timing) = &result.timing {
        let embed = skips_embeddings.then_some("skipped");
        println!("  Phases:        {}", timing.phase_line(embed));
        println!();
        println!("{}", timing.format_report());
    }
    println!();
    println!("Repository ID: {}", built.info.id);
}

/// Where the vectors are from that this run did not compute from the whole
/// text, and how many it left out: `", 40 kept from the previous index"`.
fn vector_origins(result: &analyzer::AnalysisResult) -> String {
    [
        (result.embeddings_reused, "kept from the previous index"),
        (result.embeddings_shared, "taken from other checkouts"),
        (
            result.embeddings_cut,
            "cut short because the server refused the whole text",
        ),
        (result.embeddings_pending, "left for later"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, origin)| format!(", {count} {origin}"))
    .collect()
}

/// How many symbols could not be embedded and why, if there are any.
fn embedding_warning(result: &analyzer::AnalysisResult) -> Option<String> {
    let failures = result.embedding_failures;
    (failures > 0).then(|| {
        let reason = result.embedding_error.as_deref().unwrap_or("unknown error");
        format!(
            "{failures} of {} symbols could not be embedded and are invisible to semantic and \
             hybrid search: {reason}. `myc analyze --force` embeds them and keeps the others.",
            result.symbols_total
        )
    })
}

/// Fail when a cached index is not fully embedded.
///
/// `--strict-embeddings` asserts a property of the index that is *used*, not
/// merely of the run that happened to build it. A fresh cache short-circuits
/// analysis, so the assertion is re-checked against the accounting persisted in
/// the index. An index written before embedding accounting existed has no
/// record; that is unverifiable rather than clean, so strict mode rejects it and
/// points at the re-analysis that would produce a verdict.
pub(crate) async fn enforce_strict_embeddings(db_path: &Path, repo_id: &str) -> Result<()> {
    let store = Store::open_existing(db_path, repo_id).await?;
    match myceliums_core::EmbeddingStats::load(&store).await? {
        // Reuse the canonical wording rather than restating it: this message
        // and EmbeddingStats::partial_index_warning had already drifted apart
        // once, which is what #48 reported.
        Some(stats) if stats.is_partial() => anyhow::bail!(
            "strict-embeddings: cached index is partial — {}. Re-run with --force to rebuild.",
            stats
                .partial_index_warning()
                .expect("is_partial() => warning")
        ),
        Some(_) => Ok(()),
        None => anyhow::bail!(
            "strict-embeddings: cached index has no embedding accounting, so its \
             coverage cannot be verified (it predates embedding accounting or was \
             built with --skip-embeddings). Re-run with --force to rebuild."
        ),
    }
}

/// Analyze a repository for interactive session startup (the `myc` session
/// bootstrap and auto-analyze hooks).
///
/// Session startup trades embedding coverage for speed: it forces a fresh index
/// and, by default, skips embedding generation entirely (`myc analyze . --force`
/// adds semantic vectors later). That default is a *default*, not a law — when
/// the caller asks for strict embeddings, the session path must generate
/// vectors and enforce full coverage like any other analysis. Hardcoding the
/// policy here is what made `--strict-embeddings` a silent no-op (#51).
pub(crate) async fn cmd_analyze_for_session(
    path: &Path,
    embedding_policy: EmbeddingPolicy,
) -> Result<()> {
    const SESSION_FORCE_REANALYZE: bool = true;
    const SESSION_CACHE_MAX_AGE_MINUTES: u64 = 60;

    cmd_analyze(
        path,
        SESSION_FORCE_REANALYZE,
        SESSION_CACHE_MAX_AGE_MINUTES,
        embedding_policy,
        false,
        &[],
    )
    .await
}

/// `myc analyze --watch`: brings the index up to date whenever a file it is
/// made from changes, the way it was built. For what asks no questions, like
/// the dashboard, and for projects whose analysis takes too long to run before
/// an answer (#184).
pub(crate) async fn cmd_watch(path: &Path, skip_embeddings: bool) -> Result<()> {
    let project = std::fs::canonicalize(path)
        .with_context(|| format!("Path does not exist: {}", path.display()))?;
    let (mut events, _debouncer) = myceliums_core::watch::start_watching(&project)?;
    println!(
        "Watching {} for changes (Ctrl+C to stop)...",
        project.display()
    );
    // First whatever changed while nobody watched: since the analysis began.
    loop {
        if let Err(e) = update_index(&project, skip_embeddings).await {
            eprintln!("    Error during re-analysis: {e:#}");
        }
        if events.recv().await.is_none() {
            return Ok(());
        }
        // The analysis sees whatever else has changed by now, too.
        while events.try_recv().is_ok() {}
    }
}

/// Analyzes `project` again if a file its index is made from changed.
async fn update_index(project: &Path, skip_embeddings: bool) -> Result<()> {
    let repo_id = analyzer::repo_id_from_path(project);
    let mut waited = false;
    let (info, lock) = loop {
        let registry = RepoRegistry::load(&registry_path())?;
        let info = registry.require(&repo_id)?.clone();
        let changed = changed_files(&info).await?;
        if changed.is_empty() {
            return Ok(());
        }
        match AnalysisLock::acquire(&data_dir(), &repo_id)? {
            LockOutcome::Acquired(lock) => {
                println!(
                    "  {} changed file(s): {}",
                    changed.len(),
                    changed.join(", ")
                );
                break (info, lock);
            }
            // A question to `myc` or to the MCP server started it. It may have
            // seen these changes, or not.
            LockOutcome::AlreadyRunning { pid } => {
                if !std::mem::replace(&mut waited, true) {
                    println!("  Waiting for process {pid}, which analyzes the project already");
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    };
    let mut build = IndexBuild::again(&data_dir(), &info).await?;
    if skip_embeddings {
        build = build.embed_later();
    }
    let started = Instant::now();
    let built = build.run(&lock).await?;
    println!(
        "    Updated in {:.1} s: {} symbols, {} files, {} relationships",
        started.elapsed().as_secs_f64(),
        built.analysis.symbol_count,
        built.analysis.file_count,
        built.analysis.relationship_count
    );
    if let Some(warning) = embedding_warning(&built.analysis) {
        eprintln!("    ⚠ {warning}");
    }
    Ok(())
}

/// The files whose change the index `info` describes has not seen.
async fn changed_files(info: &RepoInfo) -> Result<Vec<String>> {
    let db_path = RepoRegistry::repo_db_path(&data_dir(), &info.id);
    let store = Store::open_existing(&db_path, &info.id).await?;
    let files = Arc::new(store.get_files().await?);
    let changed = myceliums_core::freshness::changed_files(info, files, &store).await;
    Ok(changed
        .unwrap_or_default()
        .iter()
        .map(|file| file.display().to_string())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::cli::{Cli, Commands};
    use clap::Parser;
    use myceliums_core::CommunityPlan;
    use tempfile::TempDir;

    /// A run that embeds from scratch says so — model, longer first index,
    /// the fast option — and a run whose previous vectors carry over is quiet.
    #[test]
    fn the_first_index_notice_names_the_model_and_the_fast_option() {
        let section = myceliums_core::config::EmbeddingSection::default();
        let notice = first_index_notice(&section, None, &[]).expect("nothing to reuse");
        assert!(notice.contains("jina-embeddings-v2-base-code"), "{notice}");
        assert!(notice.contains("reuse the vectors"), "{notice}");
        assert!(notice.contains("multilingual-e5-small"), "{notice}");
        let fast = myceliums_core::config::EmbeddingSection {
            model: "multilingual-e5-small".to_string(),
            chunking: Some(false),
            ..Default::default()
        };
        let notice = first_index_notice(&fast, None, &[]).unwrap();
        assert!(!notice.contains("faster first index"), "{notice}");
    }

    /// An index embedded with another model or template than the project
    /// now configures is re-analyzed instead of reused (#157), as is one some
    /// of whose symbols still wait for their vector (#184); the same embedder
    /// and an index without an embedder record are left to the freshness
    /// check.
    #[tokio::test]
    async fn outdated_vectors_need_a_re_analysis() {
        use myceliums_core::{EmbeddingStats, IndexEmbeddingMeta};
        let root = TempDir::new().unwrap();
        let db = root.path().join("db");
        let store = Store::open(&db, "r").await.unwrap();
        store
            .store_symbols(&[myceliums_storage::CodeSymbol {
                uid: "u".into(),
                name: "f".into(),
                qualified_name: "f".into(),
                kind: myceliums_storage::SymbolKind::Function,
                file_path: "a.rs".into(),
                start_line: 1,
                end_line: 1,
                signature: "fn f()".into(),
                content: "fn f() {}".into(),
                repo_id: "r".into(),
                metadata: None,
            }])
            .await
            .unwrap();
        assert_eq!(outdated_vectors(root.path(), &db, "r").await, None);

        let write_config = |model: &str| {
            std::fs::write(
                root.path().join(config::CONFIG_FILENAME),
                format!("[embedding]\nmodel = \"{model}\"\n"),
            )
            .unwrap();
        };
        write_config("multilingual-e5-small");
        let section = ProjectConfig::load(&root.path().join(config::CONFIG_FILENAME))
            .unwrap()
            .embedding;
        let recorded = IndexEmbeddingMeta::from_config(&section).unwrap();
        store
            .set_index_meta(
                IndexEmbeddingMeta::META_KEY,
                &serde_json::to_string(&recorded).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(outdated_vectors(root.path(), &db, "r").await, None);

        write_config("granite-embedding-small-english-r2");
        let change = outdated_vectors(root.path(), &db, "r")
            .await
            .expect("a model change needs a re-analysis");
        assert!(change.contains("multilingual-e5-small"), "{change}");
        assert!(
            change.contains("granite-embedding-small-english-r2"),
            "{change}"
        );

        write_config("multilingual-e5-small");
        for (embedded, failures, reason) in [
            (7, 0, Some("3 symbols have no vector yet".to_string())),
            // The model could not embed them: neither can the next run.
            (7, 3, None),
            (10, 0, None),
        ] {
            let stats = EmbeddingStats {
                symbols_total: 10,
                symbols_embedded: embedded,
                embedding_failures: failures,
            };
            stats.record(&store).await.unwrap();
            assert_eq!(outdated_vectors(root.path(), &db, "r").await, reason);
        }
    }

    /// #243: the warning named the number of vectors as that of the symbols
    /// without one, and no reason.
    #[test]
    fn a_partial_index_says_how_many_symbols_are_missing_and_why() {
        let mut result = analyzer::AnalysisResult {
            symbols_total: 100,
            symbols_embedded: 93,
            ..Default::default()
        };
        assert_eq!(embedding_warning(&result), None);
        result.embedding_failures = 7;
        result.embedding_error = Some("Embedding API returned 401: no key".to_string());
        let warning = embedding_warning(&result).unwrap();
        assert!(warning.starts_with("7 of 100 symbols"), "{warning}");
        assert!(warning.contains("returned 401: no key"), "{warning}");
    }

    /// #272: `--strict-embeddings` went by the count of failures alone, and a
    /// failed write was none.
    #[test]
    fn a_new_index_with_a_symbol_without_a_vector_does_not_pass_the_strict_check() {
        check_full_coverage(&EmbeddingStats::complete(100, 100)).unwrap();
        let error = check_full_coverage(&EmbeddingStats::complete(100, 40)).unwrap_err();
        let error = error.to_string();
        assert!(error.contains("60 of 100 symbols"), "{error}");
    }

    /// #272: nobody heard that a vector stands for the beginning of its symbol.
    #[test]
    fn the_output_says_where_vectors_are_from_and_how_many_texts_were_cut() {
        let mut result = analyzer::AnalysisResult::default();
        assert_eq!(vector_origins(&result), "");
        result.embeddings_reused = 40;
        result.embeddings_cut = 19;
        assert_eq!(
            vector_origins(&result),
            ", 40 kept from the previous index, 19 cut short because the server refused the \
             whole text"
        );
    }

    #[test]
    fn test_safeguard_rejects_home_directory() {
        let home = dirs::home_dir().expect("need home dir for test");
        let result = check_session_safeguards(&home, false);
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("home directory"),
            "Expected home directory error, got: {}",
            err_msg
        );
    }

    #[test]
    fn test_safeguard_rejects_non_git_directory() {
        let tmp = TempDir::new().unwrap();
        let result = check_session_safeguards(tmp.path(), false);
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains(".git"),
            "Expected git error, got: {}",
            err_msg
        );
    }

    #[test]
    fn test_safeguard_allows_non_git_with_override() {
        let tmp = TempDir::new().unwrap();
        let result = check_session_safeguards(tmp.path(), true);
        assert!(result.is_ok());
    }

    #[test]
    fn test_safeguard_allows_git_directory() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join(".git")).unwrap();
        let result = check_session_safeguards(tmp.path(), false);
        assert!(result.is_ok());
    }

    #[test]
    fn test_is_dangerous_ancestor() {
        // Test known dangerous ancestors
        assert!(is_dangerous_ancestor(Path::new("/")));
        assert!(is_dangerous_ancestor(Path::new("/Users")));
        assert!(is_dangerous_ancestor(Path::new("/home")));

        // Test that regular paths are not dangerous
        assert!(!is_dangerous_ancestor(Path::new("/Users/marc")));
        assert!(!is_dangerous_ancestor(Path::new("/home/user")));
        assert!(!is_dangerous_ancestor(Path::new("/var/tmp")));
    }

    #[test]
    fn test_is_home_ancestor() {
        // Create temporary paths for testing
        let tmp = TempDir::new().unwrap();
        let home = tmp.path();

        // Parent should be detected as ancestor
        if let Some(parent) = home.parent() {
            assert!(is_home_ancestor(parent, home));
        }

        // Home itself should not be ancestor of itself
        assert!(!is_home_ancestor(home, home));

        // Non-parent should not be ancestor
        let other = TempDir::new().unwrap();
        assert!(!is_home_ancestor(other.path(), home));
    }

    #[test]
    fn test_safeguard_nonexistent_path_fails() {
        let result = check_session_safeguards(Path::new("/nonexistent/path/abcdef"), false);
        // Should fail (fail closed on canonicalize error)
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("canonicalize"),
            "Expected canonicalize error, got: {}",
            err_msg
        );
    }

    #[test]
    fn strict_flag_resolves_to_strict_policy() {
        let policy = EmbeddingPolicy::from_flags(false, true);
        assert_eq!(policy, EmbeddingPolicy::EmbedStrict);
        assert!(policy.is_strict());
        assert!(!policy.skips_embeddings());
    }

    #[test]
    fn plain_analyze_embeds_without_strictness() {
        let policy = EmbeddingPolicy::from_flags(false, false);
        assert_eq!(policy, EmbeddingPolicy::Embed);
        assert!(!policy.is_strict());
        assert!(!policy.skips_embeddings());
    }

    #[test]
    fn skip_flag_disables_embedding_and_strictness() {
        let policy = EmbeddingPolicy::from_flags(true, false);
        assert_eq!(policy, EmbeddingPolicy::Skip);
        assert!(policy.skips_embeddings());
        assert!(!policy.is_strict());
    }

    /// `--skip-embeddings` and `--strict-embeddings` are mutually exclusive at
    /// the CLI layer; if they ever reach the resolver together, skipping wins
    /// rather than silently claiming a verified index.
    #[test]
    fn skip_wins_over_strict_when_both_are_set() {
        assert_eq!(
            EmbeddingPolicy::from_flags(true, true),
            EmbeddingPolicy::Skip
        );
    }

    /// clap must reject the contradictory flag pair outright, so the conflict
    /// never becomes a silent precedence decision.
    #[test]
    fn cli_rejects_skip_combined_with_strict() {
        let parsed = Cli::try_parse_from([
            "myc",
            "analyze",
            ".",
            "--skip-embeddings",
            "--strict-embeddings",
        ]);
        assert!(
            parsed.is_err(),
            "--skip-embeddings with --strict-embeddings must be rejected"
        );
    }

    /// #172: `--skip-communities` reaches the analyze command, and becomes a
    /// skip plan that names the flag.
    #[test]
    fn skip_communities_flag_parses_into_a_skip_plan() {
        let parsed = Cli::try_parse_from(["myc", "analyze", ".", "--skip-communities"]).unwrap();
        let Commands::Analyze {
            skip_communities, ..
        } = parsed.command
        else {
            panic!("not analyze");
        };
        assert!(skip_communities);
        assert_eq!(
            CommunityPlan::new(None, skip_communities, "`--skip-communities`"),
            CommunityPlan::Skip("`--skip-communities`".into())
        );
        assert!(matches!(
            CommunityPlan::new(None, false, "`--skip-communities`"),
            CommunityPlan::Run(_)
        ));
    }

    /// The bug in one assertion: `myc session --strict-embeddings` must not
    /// resolve to the skip-everything policy that made the flag a no-op.
    #[test]
    fn session_honors_strict_embeddings_flag() {
        let parsed = Cli::try_parse_from(["myc", "session", "--strict-embeddings"])
            .expect("session must accept --strict-embeddings");
        let Commands::Session {
            strict_embeddings, ..
        } = parsed.command
        else {
            panic!("expected the session subcommand");
        };
        assert!(strict_embeddings, "flag must reach the session command");

        let policy = EmbeddingPolicy::for_session(strict_embeddings);
        assert_eq!(policy, EmbeddingPolicy::EmbedStrict);
        assert!(
            policy.is_strict(),
            "strict session bootstrap must enforce full coverage"
        );
        assert!(
            !policy.skips_embeddings(),
            "strict session bootstrap must generate vectors, not skip them"
        );
    }

    /// Session startup stays fast by default: no flag means no embeddings.
    #[test]
    fn session_skips_embeddings_by_default() {
        let parsed =
            Cli::try_parse_from(["myc", "session"]).expect("session must parse without flags");
        let Commands::Session {
            strict_embeddings, ..
        } = parsed.command
        else {
            panic!("expected the session subcommand");
        };
        assert!(!strict_embeddings);

        let policy = EmbeddingPolicy::for_session(strict_embeddings);
        assert_eq!(policy, EmbeddingPolicy::Skip);
        assert!(policy.skips_embeddings());
    }

    /// An index with no persisted accounting cannot be certified as complete,
    /// so strict mode must fail rather than assume success.
    #[tokio::test]
    async fn strict_mode_rejects_cached_index_without_accounting() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("db");
        // Materialize an index that has never recorded embedding accounting.
        Store::open(&db_path, "repo-under-test").await.unwrap();

        let err = enforce_strict_embeddings(&db_path, "repo-under-test")
            .await
            .expect_err("unverifiable coverage must fail strict mode");
        let msg = err.to_string();
        assert!(
            msg.contains("strict-embeddings"),
            "error must name the flag it enforces, got: {msg}"
        );
        assert!(
            msg.contains("--force"),
            "error must tell the user how to recover, got: {msg}"
        );
    }

    /// A fully-embedded cached index satisfies strict mode without re-analysis.
    #[tokio::test]
    async fn strict_mode_accepts_fully_embedded_cached_index() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("db");
        let store = Store::open(&db_path, "repo-under-test").await.unwrap();
        myceliums_core::EmbeddingStats::complete(12, 12)
            .record(&store)
            .await
            .unwrap();

        enforce_strict_embeddings(&db_path, "repo-under-test")
            .await
            .expect("a complete index must pass strict mode");
    }

    /// The silent-success path: reusing a partial index under `--strict-embeddings`
    /// previously exited 0. It must now fail and say how bad the coverage is.
    #[tokio::test]
    async fn strict_mode_rejects_partial_cached_index() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("db");
        let store = Store::open(&db_path, "repo-under-test").await.unwrap();
        myceliums_core::EmbeddingStats {
            symbols_total: 10,
            symbols_embedded: 4,
            embedding_failures: 6,
        }
        .record(&store)
        .await
        .unwrap();

        let err = enforce_strict_embeddings(&db_path, "repo-under-test")
            .await
            .expect_err("a partial cached index must fail strict mode");
        let msg = err.to_string();
        assert!(
            msg.contains("4 of 10"),
            "error must quantify coverage: {msg}"
        );
        assert!(
            msg.contains("6 embedding failures"),
            "error must report the failure count: {msg}"
        );
    }
}
