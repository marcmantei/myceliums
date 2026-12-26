//! What an index records about itself: how much of it is embedded, and how its
//! calls were resolved. How current it is, [`crate::repo::Graph`] says.

use crate::errors::ToolError;
use myceliums_storage::Store;

/// Load the partial-index warning for a store, if the index is partially
/// embedded. Reads the accounting recorded at index time — no per-query vector
/// scan. Returns `None` when the index is complete or has no accounting.
///
/// A genuine load error is logged (so it is observable rather than silently
/// indistinguishable from "no warning") but does not fail the query.
pub(crate) async fn partial_index_warning(store: &Store) -> Option<String> {
    match myceliums_core::EmbeddingStats::load(store).await {
        // Being embedded in the background (#157): not a failure.
        Ok(Some(stats))
            if stats.is_partial() && crate::embedding_jobs::is_running(store.repo_id()) =>
        {
            Some(format!(
                "embeddings are being built in the background: {} of {} symbols have vectors \
                 so far; the others are not yet found by semantic and hybrid search",
                stats.symbols_embedded, stats.symbols_total
            ))
        }
        // Not embedding now: after a refresh, or a stopped or failed run.
        Ok(stats) => {
            let next = if crate::refresh::embeds_soon(store.repo_id()) {
                "the rest is embedded in the background in a moment"
            } else {
                "call analyze to embed the rest (it resumes where the last run stopped)"
            };
            let warning = stats.and_then(|stats| stats.partial_index_warning());
            warning.map(|warning| format!("{warning}; {next}"))
        }
        Err(e) => {
            tracing::warn!("Failed to load embedding accounting for partial-index warning: {e}");
            None
        }
    }
}

/// The call resolution statistics recorded at index time, if any. A load
/// error is logged and treated as absent: these only add a note.
pub(crate) async fn call_resolution(store: &Store) -> Option<myceliums_core::CallResolutionStats> {
    match myceliums_core::CallResolutionStats::load(store).await {
        Ok(stats) => stats,
        Err(e) => {
            tracing::warn!("Failed to load call resolution statistics: {e}");
            None
        }
    }
}

/// Load the embedding accounting for a store, for reporting in the `analyze`
/// response's cached path.
///
/// A genuine load error propagates. A *missing* record means one of two
/// things. With embedding metadata, a legacy index built before accounting
/// existed: treated as fully embedded (using `symbol_count` as the total)
/// rather than "0 of N", which would falsely imply a total embedding failure.
/// Without it, an index built with `skip_embeddings`: no vectors, and no
/// failures — reported as "0 of N", as a fresh run reports it, so a cached
/// answer does not claim embeddings the index lacks (#151). Search treats
/// such an index as having no vectors as well. Centralized so the cached and
/// non-cached query paths derive the reported counts the same way — the
/// non-cached path gets the equivalent record straight from
/// `AnalysisResult::embedding_stats`.
pub(crate) async fn load_embedding_stats(
    store: &Store,
    symbol_count: usize,
) -> Result<myceliums_core::EmbeddingStats, ToolError> {
    let loaded = myceliums_core::EmbeddingStats::load(store)
        .await
        .map_err(|e| ToolError::internal("cannot read embedding accounting", e))?;
    if let Some(stats) = loaded {
        return Ok(stats);
    }
    let has_meta = store
        .get_index_meta(myceliums_core::IndexEmbeddingMeta::META_KEY)
        .await
        .map_err(|e| ToolError::internal("cannot read embedding metadata", e))?
        .is_some();
    Ok(if has_meta {
        myceliums_core::EmbeddingStats::complete(symbol_count, symbol_count)
    } else {
        myceliums_core::EmbeddingStats {
            symbols_total: symbol_count,
            symbols_embedded: 0,
            embedding_failures: 0,
        }
    })
}

#[cfg(test)]
mod tests {
    use crate::format;

    #[test]
    fn partial_index_warning_is_banded_onto_search_body() {
        let warning = myceliums_core::EmbeddingStats {
            symbols_total: 3,
            symbols_embedded: 1,
            embedding_failures: 2,
        }
        .partial_index_warning()
        .expect("partial index must warn");
        assert!(warning.contains("1 of 3 symbols"));

        let body = format::with_index_warning(Some(warning), "results table".to_string());
        assert!(body.starts_with("⚠ "));
        assert!(body.contains("results table"));
    }

    /// A complete index yields no warning, so the search body is passed through
    /// untouched — no banner.
    #[test]
    fn complete_index_leaves_search_body_untouched() {
        let warning = myceliums_core::EmbeddingStats::complete(2, 2).partial_index_warning();
        assert_eq!(warning, None);

        let body = format::with_index_warning(warning, "results table".to_string());
        assert_eq!(body, "results table");
    }
}
