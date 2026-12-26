//! A keyword search over every indexed repository at once (#221).
//!
//! The indexes are read one after the other, beside the graph cache: what the
//! cache holds stays there, and a search needs the memory of one more
//! repository, however many there are. They are read as they are: bringing all
//! of them up to date first would take minutes.

use crate::checkout::{Checkout, Place};
use crate::demotion::TestPolicy;
use crate::error::Result;
use crate::search::PooledRanking;
use crate::service::{GraphCacheLimits, GraphService};
use myceliums_storage::{CodeSymbol, RepoInfo, RepoRegistry};
use std::path::{Path, PathBuf};

/// Symbols of one repository that take part in the ranking of all of them.
const MIN_DEPTH: usize = 200;

/// What a search over several repositories found.
#[derive(Debug, Clone, Default)]
pub struct ReposSearch {
    /// The matches of all repositories, best first.
    pub hits: Vec<RepoHit>,
    /// How many repositories were searched.
    pub searched: usize,
    /// The ids of those whose index could not be read.
    pub unreadable: Vec<String>,
}

/// A symbol and the repository it is in.
#[derive(Debug, Clone)]
pub struct RepoHit {
    /// The repository.
    pub repo: RepoInfo,
    /// The symbol.
    pub symbol: CodeSymbol,
    /// BM25 relevance score, comparable between the repositories.
    pub score: f64,
}

/// Searches the repositories `service` knows by the words of `query`, with
/// test code placed by `tests`, for the best `limit` matches. Every repository
/// takes part with its best 200 symbols, or with `limit` if that is more.
///
/// Of several checkouts of a project (worktrees, clones) one is searched, and
/// repositories whose directory is gone are left out.
pub async fn search_repos(
    service: &GraphService,
    query: &str,
    limit: usize,
    tests: &TestPolicy,
) -> Result<ReposSearch> {
    let repos = projects(&service.load_registry()?);
    let one_at_a_time = GraphService::with_limits(
        service.data_dir(),
        GraphCacheLimits {
            max_repos: 1,
            max_bytes: None,
        },
    );
    let mut found = ReposSearch::default();
    let mut ranking = PooledRanking::new(query, tests.depth_for(limit).max(MIN_DEPTH));
    for (i, repo) in repos.iter().enumerate() {
        let reader = if service.is_cached(&repo.id) {
            service
        } else {
            &one_at_a_time
        };
        let symbols = match reader.graph(&repo.id).await {
            Ok(graph) => graph.symbols().await,
            Err(error) => Err(error),
        };
        match symbols {
            Ok(symbols) => {
                ranking.add(i, &symbols);
                found.searched += 1;
            }
            Err(error) => {
                tracing::warn!("Cannot search {}: {error}", repo.id);
                found.unreadable.push(repo.id.clone());
            }
        }
    }
    let hits = ranking
        .ranked()
        .into_iter()
        .map(|(i, symbol, score)| RepoHit {
            repo: repos[i].clone(),
            symbol,
            score,
        })
        .collect();
    found.hits = tests.top(hits, limit, |hit| tests.demoted_class(&hit.symbol));
    Ok(found)
}

/// The repositories of `registry` that are there, one per project: the main
/// checkout rather than a worktree, then the one analyzed last.
fn projects(registry: &RepoRegistry) -> Vec<RepoInfo> {
    struct Candidate<'a> {
        info: &'a RepoInfo,
        is_linked: bool,
        /// Where the project is kept, and which part of it was analyzed.
        places: Vec<Place>,
        part: PathBuf,
    }
    let mut candidates: Vec<Candidate> = registry
        .list()
        .into_iter()
        .filter_map(|info| {
            let path = Path::new(&info.path).canonicalize().ok()?;
            let checkout = Checkout::around(&path);
            let part = checkout.as_ref().and_then(|checkout| {
                let part = path.strip_prefix(&checkout.top).ok()?;
                Some(part.to_path_buf())
            });
            Some(Candidate {
                info,
                is_linked: checkout.as_ref().is_some_and(|c| c.is_linked),
                places: checkout.map(|c| c.places()).unwrap_or_default(),
                part: part.unwrap_or_default(),
            })
        })
        .collect();
    candidates.sort_by(|a, b| {
        a.is_linked
            .cmp(&b.is_linked)
            .then_with(|| b.info.analyzed_at.cmp(&a.info.analyzed_at))
    });
    let mut chosen: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        let is_known = chosen.iter().any(|other| {
            other.part == candidate.part
                && candidate.places.iter().any(|p| other.places.contains(p))
        });
        if !is_known {
            chosen.push(candidate);
        }
    }
    chosen.into_iter().map(|c| c.info.clone()).collect()
}
