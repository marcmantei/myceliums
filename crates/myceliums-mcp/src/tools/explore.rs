//! `explore_code`: one answer to "how does X work?" (#217). The answer is
//! built by [`myceliums_core::explore`]; this module adds the vector search
//! of an index that has embeddings, and frames the text.

use super::prelude::*;
use myceliums_core::explore::{ExploreOptions, Explorer, WorkingTree};
use myceliums_core::{TestPolicy, DEFAULT_VECTOR_CANDIDATES};
use myceliums_storage::CodeSymbol;

/// What stands around the answer in the result: the line on the index, the
/// marks of the quoted source, a notice.
const FRAME_CHARS: usize = 400;

#[tool_router(router = explore_router, vis = "pub(crate)")]
impl MyceliumsMcp {
    #[tool(
        name = "explore_code",
        description = "How does X work? One answer with the source of the functions involved (the lines on disk now: no need to open the files), how they call each other and what else depends on them.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    pub(crate) async fn explore_code(
        &self,
        Parameters(params): Parameters<ExploreCodeParams>,
    ) -> TextResult {
        retry_on_index_change(|| self.explore_code_once(params.clone())).await
    }
}

impl MyceliumsMcp {
    /// One run of `explore_code` (see [`retry_on_index_change`]).
    async fn explore_code_once(&self, params: ExploreCodeParams) -> TextResult {
        require_query("query", &params.query)?;
        let max_chars = params.max_chars.unwrap_or(ExploreOptions::DEFAULT_CHARS);
        let options = ExploreOptions::with_max_chars(max_chars.saturating_sub(FRAME_CHARS));
        let graph = self.graph_for(params.repo_id.as_deref()).await?;
        let symbols = graph.symbols().await?;
        let relationships = graph.relationships().await?;
        let nearest = self.nearest_in_meaning(&graph, &params.query).await;
        // The vectors come from the store: from the generation of the tables?
        graph.verify()?;
        let (nearest, notice) = match nearest {
            Ok(nearest) => (nearest, None),
            Err(e) => (
                Vec::new(),
                Some(format!(
                    "Found by keywords only; the embeddings of this index could not be used: {e:#}"
                )),
            ),
        };
        let index = graph.info().clone();
        let registry = crate::repo::registry()?;
        // Reads files and computes for a while: not on the threads that
        // answer other calls.
        let answer = tokio::task::spawn_blocking(move || {
            let here = std::env::current_dir().ok();
            let files = WorkingTree::around(here.as_deref(), &index, &symbols, &registry);
            Explorer::new(&symbols, &relationships).explore(
                &params.query,
                &nearest,
                &files,
                &options,
            )
        })
        .await
        .map_err(|e| ToolError::internal("the exploration failed", e))?;
        let body = with_notice(format::exploration(&answer), notice.as_deref());
        self.graph_text(&graph, body).await
    }

    /// The symbols nearest to `query` in meaning; none when the index has no
    /// embeddings.
    async fn nearest_in_meaning(
        &self,
        graph: &Graph<'_>,
        query: &str,
    ) -> myceliums_core::error::Result<Vec<(CodeSymbol, f64)>> {
        let store = graph.store();
        if !super::search::has_vectors(&store).await {
            return Ok(Vec::new());
        }
        let embedder = myceliums_core::embedder_for_index(&store).await?;
        let query_vector = embedder.embed_query(query).await?;
        myceliums_core::semantic_search(
            store.as_ref(),
            &query_vector,
            DEFAULT_VECTOR_CANDIDATES,
            &TestPolicy::include(),
        )
        .await
    }
}
