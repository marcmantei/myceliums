//! The page `/search`: a search that shows the code of every hit, over one or
//! all repositories, and how current the index of each repository is (#221).

use super::{test_policy, unclassified_notice};
use crate::error::{ApiError, Repo};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse};
use axum::Json;
use myceliums_core::cache::{freshness_in, outdated_format};
use myceliums_core::{search_repos, Freshness, KeywordRanking};
use myceliums_storage::CodeSymbol;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Lines of a hit that are shown.
const SHOWN_LINES: usize = 40;

pub(crate) async fn search_page() -> impl IntoResponse {
    (
        [("cache-control", "no-cache")],
        Html(include_str!("../search.html")),
    )
}

#[derive(Deserialize)]
pub(crate) struct SearchQuery {
    /// The words to search for.
    q: String,
    /// The repository to search; all of them without one.
    repo: Option<String>,
    limit: Option<usize>,
    tests: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct SearchAnswer {
    /// How many repositories were searched.
    searched: usize,
    hits: Vec<Hit>,
    /// What the reader should know about the result.
    notices: Vec<String>,
}

#[derive(Serialize)]
struct Hit {
    repo_id: String,
    repo_name: String,
    file_path: String,
    start_line: u32,
    end_line: u32,
    kind: String,
    qualified_name: String,
    score: f64,
    /// The first lines of the symbol, as they were when it was indexed.
    code: String,
    /// Lines of the symbol that `code` leaves out.
    more_lines: usize,
}

impl Hit {
    fn new(repo_id: &str, repo_name: &str, symbol: &CodeSymbol, score: f64) -> Self {
        let lines = symbol.content.lines().count();
        Self {
            repo_id: repo_id.to_string(),
            repo_name: repo_name.to_string(),
            file_path: symbol.file_path.clone(),
            start_line: symbol.start_line,
            end_line: symbol.end_line,
            kind: symbol.kind.to_string(),
            qualified_name: symbol.qualified_name.clone(),
            score,
            code: symbol
                .content
                .lines()
                .take(SHOWN_LINES)
                .collect::<Vec<_>>()
                .join("\n"),
            more_lines: lines.saturating_sub(SHOWN_LINES),
        }
    }
}

/// `GET /api/search?q=…&repo=…`.
pub(crate) async fn search_code(
    State(state): State<Arc<AppState>>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<SearchAnswer>, ApiError> {
    if query.q.trim().is_empty() {
        return Err(ApiError::bad_request(
            "the search has no words",
            "pass them as q=…",
        ));
    }
    let tests = test_policy(query.tests.as_deref())?;
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let Some(repo_id) = query.repo.filter(|repo| !repo.is_empty()) else {
        let found = search_repos(&state.graph, &query.q, limit, &tests)
            .await
            .map_err(|e| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("cannot search the repositories: {e}"),
                    "check the data directory, or search one repository with repo=<id>",
                )
            })?;
        return Ok(Json(SearchAnswer {
            searched: found.searched,
            hits: found
                .hits
                .iter()
                .map(|hit| Hit::new(&hit.repo.id, &hit.repo.name, &hit.symbol, hit.score))
                .collect(),
            notices: found
                .unreadable
                .iter()
                .map(|id| format!("The index of {id} could not be read."))
                .collect(),
        }));
    };
    let repo = Repo::new(&state, &repo_id);
    let graph = state
        .graph
        .graph(&repo_id)
        .await
        .map_err(|e| repo.error(e))?;
    let symbols = graph.symbols().await.map_err(|e| repo.error(e))?;
    let ranking = KeywordRanking::new(&symbols, &query.q).reordered(&tests);
    let info = graph.info();
    Ok(Json(SearchAnswer {
        searched: 1,
        hits: ranking
            .matches()
            .iter()
            .take(limit)
            .map(|hit| Hit::new(&info.id, &info.name, hit.symbol, hit.score))
            .collect(),
        notices: unclassified_notice(info, &tests).into_iter().collect(),
    }))
}

/// How current the index of a repository is.
#[derive(Serialize)]
pub(crate) struct IndexState {
    #[serde(flatten)]
    freshness: Freshness,
    /// Why it has to be built again although no file changed.
    outdated_format: Option<String>,
}

/// `GET /api/repos/{repo_id}/freshness`: whether files changed since the
/// analysis. It reads the project's files, so the page asks per repository,
/// and it goes past the graph cache, which holds a few repositories only.
pub(crate) async fn repo_freshness(
    State(state): State<Arc<AppState>>,
    Path(repo_id): Path<String>,
) -> Result<Json<IndexState>, ApiError> {
    let repo = Repo::new(&state, &repo_id);
    let info = state.graph.repo_info(&repo_id).map_err(|e| repo.error(e))?;
    let freshness = freshness_in(state.graph.data_dir(), &info)
        .await
        .map_err(|e| repo.error(e))?;
    Ok(Json(IndexState {
        freshness,
        outdated_format: outdated_format(&info),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{request, test_data_dir, test_symbol};

    #[tokio::test]
    async fn the_page_and_its_answers_need_words_and_a_known_repository() {
        let data = test_data_dir("code-search");
        let state = Arc::new(AppState::new(data, None));
        let (status, headers, _) = request(state.clone(), "GET", "/search", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html"));
        let (status, _, _) = request(state.clone(), "GET", "/api/search?q=%20", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, _) = request(state.clone(), "GET", "/api/search?q=a&repo=no", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = request(state.clone(), "GET", "/api/repos/no/freshness", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, body) = request(state, "GET", "/api/search?q=a", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["searched"], 0);
    }

    #[test]
    fn a_long_hit_shows_its_first_lines_and_counts_the_rest() {
        let mut symbol = test_symbol("u1", "shop-1");
        symbol.content = (1..=45).map(|i| format!("line {i}\n")).collect();
        let hit = Hit::new("shop-1", "shop", &symbol, 1.0);
        assert_eq!(hit.code.lines().count(), SHOWN_LINES);
        assert_eq!(hit.more_lines, 5);
    }
}
