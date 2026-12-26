//! Brings an index up to date before a command answers from it (#184).
//!
//! The rule is [`RefreshNeed`]'s. A command is one process: what takes longer
//! than [`LONGEST_WAIT`] is left to `myc analyze`, and the symbols whose text
//! changed get their vector from whoever needs the model next, not here.

use crate::commands::analyze::REFRESH_ADVICE;
use crate::repo::{data_dir, graph_service, registry_path};
use anyhow::Result;
use myceliums_core::analyzer::repo_id_from_path;
use myceliums_core::{
    lock, AnalysisLock, Freshness, IndexBuild, LockOutcome, NewWorktree, RefreshNeed, LONGEST_WAIT,
};
use myceliums_storage::{RepoInfo, RepoRegistry};
use std::path::Path;
use std::time::{Duration, Instant};

/// The index that `info` describes, brought up to date if files changed since
/// and that is quick. Returns its registry entry and how current it is now. A
/// refresh that fails is reported on stderr and costs nothing else.
pub(crate) async fn refreshed(info: RepoInfo) -> Result<(RepoInfo, Freshness)> {
    let (freshness, need) = state_of(&info).await?;
    match need {
        RefreshNeed::Analysis(time) if time <= LONGEST_WAIT => {}
        _ => return Ok((info, freshness)),
    }
    if let Err(e) = refresh(&info).await {
        eprintln!("⚠ The index could not be brought up to date: {e:#}");
        return Ok((info, freshness));
    }
    let info = registered(&info.id)?;
    let (freshness, _) = state_of(&info).await?;
    Ok((info, freshness))
}

/// [`refreshed`], for a command whose answer does not say how current it is:
/// a warning on stderr does when the index is behind.
pub(crate) async fn refreshed_or_warned(info: RepoInfo) -> Result<RepoInfo> {
    let (info, freshness) = refreshed(info).await?;
    if freshness.is_behind() {
        eprintln!("⚠ Index: {}", freshness.line(REFRESH_ADVICE));
    }
    Ok(info)
}

/// The first index of the linked git worktree that `dir` lies in, when another
/// checkout of its repository has one: built now if that is quick. `None` when
/// `dir` is in no such worktree, or its index has to be asked for.
pub(crate) async fn index_of_new_worktree(
    registry: &RepoRegistry,
    dir: &Path,
) -> Result<Option<RepoInfo>> {
    let Some(worktree) = NewWorktree::around(registry, dir) else {
        return Ok(None);
    };
    match RefreshNeed::of_new_worktree(&worktree, &data_dir()).await {
        RefreshNeed::Analysis(time) if time <= LONGEST_WAIT => {}
        _ => return Ok(None),
    }
    let id = repo_id_from_path(&worktree.project);
    let lock = lock(&id).await?;
    // Another process may have built it meanwhile.
    if let Ok(info) = registered(&id) {
        return Ok(Some(info));
    }
    eprintln!(
        "Building the index of this worktree like that of {}",
        worktree.like.path
    );
    let build = IndexBuild::of_new_worktree(&data_dir(), &worktree).await?;
    let built = build.embed_later().run(&lock).await?;
    // Where worktrees come, others have gone.
    if let Err(e) = myceliums_core::remove_indexes_of_gone_worktrees(&data_dir()).await {
        eprintln!("⚠ Cannot remove the indexes of worktrees that are gone: {e:#}");
    }
    Ok(Some(built.info))
}

fn registered(id: &str) -> Result<RepoInfo> {
    let registry = RepoRegistry::load(&registry_path())?;
    Ok(registry.require(id)?.clone())
}

async fn state_of(info: &RepoInfo) -> Result<(Freshness, RefreshNeed)> {
    let service = graph_service();
    let graph = service.graph(&info.id).await?;
    let (files, store) = (graph.files().await?.shared(), graph.store());
    let freshness = Freshness::of(info, files, &store).await;
    let need = RefreshNeed::of(info, &freshness, &store).await;
    Ok((freshness, need))
}

async fn refresh(info: &RepoInfo) -> Result<()> {
    let lock = lock(&info.id).await?;
    // Another process may have done it while this one waited.
    let info = registered(&info.id)?;
    if let (_, RefreshNeed::Nothing) = state_of(&info).await? {
        return Ok(());
    }
    let build = IndexBuild::again(&data_dir(), &info).await?;
    build.embed_later().run(&lock).await?;
    Ok(())
}

/// The analysis lock of the repository `id`, once whoever has it is done. Not if
/// that takes longer than a command waits: a model may run for hours.
async fn lock(id: &str) -> Result<AnalysisLock> {
    let data_dir = data_dir();
    let is_held_long = || lock::held_for(&data_dir, id).is_some_and(|time| time >= LONGEST_WAIT);
    let started = Instant::now();
    loop {
        match AnalysisLock::acquire(&data_dir, id)? {
            LockOutcome::Acquired(lock) => return Ok(lock),
            LockOutcome::AlreadyRunning { pid }
                if started.elapsed() >= LONGEST_WAIT || is_held_long() =>
            {
                anyhow::bail!("process {pid} is still working on it")
            }
            LockOutcome::AlreadyRunning { .. } => {
                tokio::time::sleep(Duration::from_millis(100)).await
            }
        }
    }
}
