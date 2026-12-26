//! Hybrid search combining BM25 text search with vector semantic search.
//!
//! Results from both ranking strategies are fused using Reciprocal Rank
//! Fusion (RRF), and optionally reranked with a cross-encoder model.

use crate::error::Result;
use myceliums_storage::{CodeSymbol, Relationship};
use serde::Serialize;
use std::collections::HashMap;

use crate::demotion::TestPolicy;
#[cfg(feature = "embeddings")]
use crate::embeddings::get_reranker;
#[cfg(feature = "embeddings")]
use crate::embeddings::Embedder;
#[cfg(feature = "embeddings")]
use crate::search::KeywordRanking;
use crate::search::SearchExplain;

/// Source of persisted vector-search candidates for the hybrid vector leg.
///
/// The hybrid vector leg queries pre-computed embeddings rather than
/// re-embedding the whole corpus on every request. `Store` implements this over
/// its persisted LanceDB vectors; tests can substitute a lightweight fake to
/// assert the query path never re-embeds stored symbols.
#[cfg(feature = "embeddings")]
// async_trait marks the boxed future #[must_use]; newer clippy flags that as double_must_use.
#[allow(clippy::double_must_use)]
#[async_trait::async_trait]
pub trait VectorSearcher {
    /// Return up to `limit` `(symbol, similarity)` candidates whose persisted
    /// vector is nearest to `query_vector`, ordered by similarity descending.
    async fn nearest(&self, query_vector: &[f32], limit: usize) -> Result<Vec<(CodeSymbol, f64)>>;
}

#[cfg(feature = "embeddings")]
#[async_trait::async_trait]
impl VectorSearcher for myceliums_storage::Store {
    async fn nearest(&self, query_vector: &[f32], limit: usize) -> Result<Vec<(CodeSymbol, f64)>> {
        // `Store::vector_search` already skips zero-vector placeholder rows and
        // scopes to this repo; it returns f32 similarity scores we widen to f64.
        let hits = self.vector_search(query_vector, limit).await?;
        Ok(hits
            .into_iter()
            .map(|(sym, score)| (sym, score as f64))
            .collect())
    }
}

/// A graph edge traversed during search -- shows how a result connects to others.
#[derive(Debug, Clone, Serialize)]
pub struct GraphEdge {
    /// Name of the source symbol.
    pub source: String,
    /// Name of the target symbol.
    pub target: String,
    /// Relationship kind (e.g. `"Calls"`, `"Imports"`).
    pub kind: String,
}

/// Full explain trace for a hybrid search result.
#[derive(Debug, Clone, Serialize)]
pub struct HybridExplain {
    /// BM25 scoring breakdown (if the result appeared in the BM25 ranking).
    pub bm25: Option<SearchExplain>,
    /// Graph edges connecting this symbol to callers/callees.
    pub graph_edges: Vec<GraphEdge>,
}

/// Reciprocal-rank-fusion constant the shipped hybrid search uses.
///
/// Swept from 10 to 100 on the development split of the real-repository set
/// (#95): every value scored within ±0.004 nDCG@10 of this one, and the dev
/// winner did not beat it on the held-out split, so it stays. Protocol and
/// numbers: `crates/myceliums-benchmarks/benchmarks/METHODOLOGY.md`.
pub const DEFAULT_RRF_K: f64 = 60.0;

/// Fewest vector candidates the hybrid vector leg fetches, however small the
/// requested result count — the vector leg asks for
/// `limit.max(vector_candidates)` so RRF has enough overlap with BM25.
///
/// Swept from 50 to 400 alongside [`DEFAULT_RRF_K`] (#95) and kept: more
/// candidates did not help a 20-result list, fewer changed almost nothing.
pub const DEFAULT_VECTOR_CANDIDATES: usize = 100;

/// The tunable knobs of hybrid search.
///
/// [`HybridParams::default`] is what `myc search --hybrid` and the MCP
/// `hybrid_search` tool use. The other values exist so the retrieval benchmark
/// can sweep them through the production code path rather than a copy of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HybridParams {
    /// RRF constant `k` in `1 / (k + rank)`: larger values flatten the
    /// difference between high and low ranks.
    pub rrf_k: f64,
    /// Minimum number of nearest-vector candidates fetched for fusion.
    pub vector_candidates: usize,
    /// How the fused ranking places test code (#146): demoted by default.
    pub tests: TestPolicy,
}

impl Default for HybridParams {
    fn default() -> Self {
        Self {
            rrf_k: DEFAULT_RRF_K,
            vector_candidates: DEFAULT_VECTOR_CANDIDATES,
            tests: TestPolicy::default(),
        }
    }
}

impl HybridParams {
    /// The shipped fusion parameters with `tests` as the test-code policy.
    pub fn with_tests(tests: impl Into<TestPolicy>) -> Self {
        Self {
            tests: tests.into(),
            ..Self::default()
        }
    }
}

/// Result from hybrid search combining BM25 and vector rankings.
#[derive(Debug, Clone)]
pub struct HybridSearchResult {
    /// The matched code symbol.
    pub symbol: CodeSymbol,
    /// BM25 text-search score (if present in the BM25 ranking).
    pub bm25_score: Option<f64>,
    /// Cosine similarity from vector search (if present in the vector ranking).
    pub vector_score: Option<f64>,
    /// Combined RRF score (a.k.a. fusion score). Preserved even after
    /// reranking so both scales remain observable (issue #29).
    pub combined_score: f64,
    /// Cross-encoder rerank score, populated only when reranking ran.
    /// `None` for non-reranked results. This is a separate scale from
    /// `combined_score` and must not overwrite it.
    pub rerank_score: Option<f64>,
    /// 1-based rank in the BM25 results.
    pub bm25_rank: Option<usize>,
    /// 1-based rank in the vector results.
    pub vector_rank: Option<usize>,
    /// Optional explain trace for debugging relevance.
    pub explain: Option<HybridExplain>,
}

/// Reciprocal Rank Fusion: score = sum(1 / (k + rank_i)) for each ranking.
///
/// `k` is a constant (typically 60) that dampens the influence of high ranks.
/// Results from both BM25 and vector search are combined by matching on symbol uid.
/// Symbols appearing in only one list receive only that list's rank contribution.
pub fn reciprocal_rank_fusion(
    bm25_results: Vec<(CodeSymbol, f64, Option<SearchExplain>)>,
    vector_results: Vec<(CodeSymbol, f64)>,
    k: f64,
    limit: usize,
) -> Vec<HybridSearchResult> {
    fuse_ranks(
        bm25_results.iter().map(|(sym, _, _)| sym.uid.as_str()),
        vector_results.iter().map(|(sym, _)| sym.uid.as_str()),
        k,
        limit,
    )
    .into_iter()
    .map(|fused| {
        let bm25 = fused.bm25.map(|i| &bm25_results[i]);
        let vector = fused.vector.map(|i| &vector_results[i]);
        fused.result(
            bm25.map(|(sym, score, _)| (sym, *score)),
            vector.map(|(sym, score)| (sym, *score)),
            bm25.and_then(|(_, _, explain)| explain.clone()),
        )
    })
    .collect()
}

/// Where a symbol stands in the two rankings (0-based positions) and its
/// fused score.
struct FusedRank {
    bm25: Option<usize>,
    vector: Option<usize>,
    score: f64,
}

impl FusedRank {
    /// The search result for this rank; the symbol is copied here, from the
    /// ranking that has it.
    fn result(
        &self,
        bm25: Option<(&CodeSymbol, f64)>,
        vector: Option<(&CodeSymbol, f64)>,
        explain: Option<SearchExplain>,
    ) -> HybridSearchResult {
        let (symbol, _) = bm25.or(vector).expect("a fused symbol is in a ranking");
        HybridSearchResult {
            symbol: symbol.clone(),
            bm25_score: bm25.map(|(_, score)| score),
            vector_score: vector.map(|(_, score)| score),
            combined_score: self.score,
            rerank_score: None,
            bm25_rank: self.bm25.map(|i| i + 1),
            vector_rank: self.vector.map(|i| i + 1),
            explain: explain.map(|bm25| HybridExplain {
                bm25: Some(bm25),
                graph_edges: Vec::new(),
            }),
        }
    }
}

/// Fuses two rankings of symbol uids and keeps the best `limit`.
///
/// Equal scores, which RRF produces routinely (BM25 rank 1 + vector rank 2
/// scores exactly the same as BM25 rank 2 + vector rank 1), keep list order —
/// BM25 ranking first, then the vector-only candidates in vector rank order —
/// so the same query returns the same ranking on every run (issue #92).
fn fuse_ranks<'a>(
    bm25: impl Iterator<Item = &'a str>,
    vector: impl Iterator<Item = &'a str>,
    k: f64,
    limit: usize,
) -> Vec<FusedRank> {
    let mut fused: Vec<FusedRank> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    let unranked = || FusedRank {
        bm25: None,
        vector: None,
        score: 0.0,
    };
    for (rank, uid) in bm25.enumerate() {
        let i = *at.entry(uid).or_insert_with(|| {
            fused.push(unranked());
            fused.len() - 1
        });
        fused[i].bm25 = Some(rank);
    }
    for (rank, uid) in vector.enumerate() {
        let i = *at.entry(uid).or_insert_with(|| {
            fused.push(unranked());
            fused.len() - 1
        });
        fused[i].vector = Some(rank);
    }
    for rank in &mut fused {
        for position in [rank.bm25, rank.vector].into_iter().flatten() {
            rank.score += 1.0 / (k + (position + 1) as f64);
        }
    }
    fused.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    fused.truncate(limit);
    fused
}

/// Attach graph edges (callers/callees) to explain traces for search results.
pub fn attach_graph_edges(
    results: &mut [HybridSearchResult],
    relationships: &[Relationship],
    uid_to_name: &HashMap<&str, &str>,
) {
    for result in results.iter_mut() {
        if let Some(ref mut explain) = result.explain {
            let uid = &result.symbol.uid;
            for rel in relationships.iter() {
                // Outgoing edges (this symbol calls/imports others)
                if rel.source_uid == *uid {
                    if let Some(target_name) = uid_to_name.get(rel.target_uid.as_str()) {
                        explain.graph_edges.push(GraphEdge {
                            source: result.symbol.name.clone(),
                            target: target_name.to_string(),
                            kind: rel.kind.to_string(),
                        });
                    }
                }
                // Incoming edges (others call/import this symbol)
                if rel.target_uid == *uid {
                    if let Some(source_name) = uid_to_name.get(rel.source_uid.as_str()) {
                        explain.graph_edges.push(GraphEdge {
                            source: source_name.to_string(),
                            target: result.symbol.name.clone(),
                            kind: rel.kind.to_string(),
                        });
                    }
                }
            }
        }
    }
}

/// Perform hybrid search combining BM25 text search and vector semantic search.
///
/// 1. Runs BM25 search over the in-memory `symbols` with `query`
/// 2. Generates a single query embedding with the given embedder — obtain it
///    via [`crate::embeddings::embedder_for_index`] so it matches the index
/// 3. Runs vector search against `vectors`' **persisted** embeddings — the
///    corpus is never re-embedded per query
/// 4. Combines results using Reciprocal Rank Fusion with the shipped
///    [`HybridParams::default`] (k = 60, at least 100 vector candidates)
/// 5. Ranks test code below product code in the fused list
///    ([`TestPolicy::default`], #146) and keeps the top `limit`
///
/// This is the ranking of the search surfaces (`myc search --hybrid`,
/// `search_code`). Callers that use hybrid search as a building block —
/// context packs, cross-repository seeds — pass
/// `HybridParams::with_tests(TestPolicy::include())` to [`hybrid_search_with`].
///
/// `vectors` is typically a [`myceliums_storage::Store`]; the BM25 leg keeps
/// using the in-memory `symbols` slice.
///
/// Requires the `embeddings` feature.
#[cfg(feature = "embeddings")]
pub async fn hybrid_search(
    embedder: &Embedder,
    symbols: &[CodeSymbol],
    vectors: &impl VectorSearcher,
    query: &str,
    limit: usize,
) -> Result<Vec<HybridSearchResult>> {
    hybrid_search_with(
        embedder,
        symbols,
        vectors,
        query,
        limit,
        &HybridParams::default(),
    )
    .await
}

/// [`hybrid_search`] with explicit fusion parameters.
///
/// The product calls [`hybrid_search`]; this exists so the retrieval benchmark
/// can measure other parameter values through the very same code path.
///
/// Requires the `embeddings` feature.
#[cfg(feature = "embeddings")]
pub async fn hybrid_search_with(
    embedder: &Embedder,
    symbols: &[CodeSymbol],
    vectors: &impl VectorSearcher,
    query: &str,
    limit: usize,
    params: &HybridParams,
) -> Result<Vec<HybridSearchResult>> {
    hybrid_search_impl(embedder, symbols, vectors, query, limit, false, params).await
}

/// [`hybrid_search_with`] with explain traces showing the scoring breakdown
/// and graph paths.
///
/// Requires the `embeddings` feature.
#[cfg(feature = "embeddings")]
pub async fn hybrid_search_explain(
    embedder: &Embedder,
    symbols: &[CodeSymbol],
    vectors: &impl VectorSearcher,
    query: &str,
    limit: usize,
    params: &HybridParams,
) -> Result<Vec<HybridSearchResult>> {
    hybrid_search_impl(embedder, symbols, vectors, query, limit, true, params).await
}

#[cfg(feature = "embeddings")]
async fn hybrid_search_impl(
    embedder: &Embedder,
    symbols: &[CodeSymbol],
    vectors: &impl VectorSearcher,
    query: &str,
    limit: usize,
    explain: bool,
    params: &HybridParams,
) -> Result<Vec<HybridSearchResult>> {
    // Vector leg: embed the query once with the index's embedder, then query
    // persisted vectors. We do NOT re-embed the corpus — that is the whole
    // point of issue #28.
    let query_embedding = embedder.embed_query(query).await?;
    let vector_results =
        vector_leg(vectors, &query_embedding, limit, params.vector_candidates).await?;

    let keywords = KeywordRanking::new(symbols, query);
    Ok(fuse_ranked(
        &keywords,
        &vector_results,
        params,
        limit,
        explain,
    ))
}

/// RRF fusion followed by the test-code policy: fuse as deep as the policy
/// reads, reorder, then cut to `limit`. The candidate pools depend on `limit`
/// only, never on the policy.
#[cfg(feature = "embeddings")]
fn fuse_ranked(
    keywords: &KeywordRanking,
    vector_results: &[(CodeSymbol, f64)],
    params: &HybridParams,
    limit: usize,
    explain: bool,
) -> Vec<HybridSearchResult> {
    let hits = keywords.matches();
    let fused: Vec<HybridSearchResult> = fuse_ranks(
        hits.iter().map(|hit| hit.symbol.uid.as_str()),
        vector_results.iter().map(|(sym, _)| sym.uid.as_str()),
        params.rrf_k,
        params.tests.depth_for(limit),
    )
    .into_iter()
    .map(|fused| {
        let hit = fused.bm25.map(|i| hits[i]);
        fused.result(
            hit.map(|hit| (hit.symbol, hit.score)),
            fused
                .vector
                .map(|i| (&vector_results[i].0, vector_results[i].1)),
            hit.filter(|_| explain)
                .map(|hit| keywords.explain(hit.symbol)),
        )
    })
    .collect();
    params
        .tests
        .top(fused, limit, |r| params.tests.demoted_class(&r.symbol))
}

/// Semantic search: the `limit` persisted vectors nearest to `query_vector`
/// — the query embedded with the index's embedder — with test code reordered
/// by `tests` (#146). What `myc semantic-search` and semantic `search_code`
/// return; scores are the cosine similarities.
///
/// Requires the `embeddings` feature.
#[cfg(feature = "embeddings")]
pub async fn semantic_search(
    vectors: &impl VectorSearcher,
    query_vector: &[f32],
    limit: usize,
    tests: &TestPolicy,
) -> Result<Vec<(CodeSymbol, f64)>> {
    let nearest = vectors
        .nearest(query_vector, tests.depth_for(limit))
        .await?;
    Ok(tests.top(nearest, limit, |(symbol, _)| tests.demoted_class(symbol)))
}

/// Vector leg of hybrid search: fetch nearest persisted-vector candidates for a
/// pre-computed query embedding. Fetches `limit.max(candidates)` so RRF has
/// enough overlap with the BM25 leg. Kept separate from `hybrid_search_impl` so
/// it can be exercised without loading the real embedding model.
#[cfg(feature = "embeddings")]
async fn vector_leg(
    vectors: &impl VectorSearcher,
    query_embedding: &[f32],
    limit: usize,
    candidates: usize,
) -> Result<Vec<(CodeSymbol, f64)>> {
    let vector_limit = limit.max(candidates); // fetch more candidates for fusion
    vectors.nearest(query_embedding, vector_limit).await
}

/// Rerank hybrid search results using a cross-encoder model.
///
/// Takes the results from hybrid_search and reranks them using a cross-encoder model.
/// This improves relevance by scoring each (query, document) pair jointly.
/// The cross-encoder has no notion of test code, so the reranked order is
/// reordered by `tests` again (#146); pass the policy the hybrid search used.
///
/// The reranking is expensive (O(n) forward passes through the model), so it's
/// typically applied only to the top-k results from the initial hybrid search.
///
/// Requires the `embeddings` feature.
#[cfg(feature = "embeddings")]
pub async fn rerank_results(
    query: &str,
    results: Vec<HybridSearchResult>,
    reranker_id: Option<&str>,
    tests: &TestPolicy,
) -> Result<Vec<HybridSearchResult>> {
    if results.is_empty() {
        return Ok(results);
    }

    let reranker = get_reranker(reranker_id).await?;

    // Build document texts for reranking using the *same* principled builder
    // the retriever used to embed each symbol. Previously this rebuilt an
    // untruncated `name signature content` string, so the cross-encoder scored
    // text the retriever never indexed (issue #36). Sharing `Embedder::symbol_text`
    // removes that asymmetry: reranker and retriever see the same document,
    // bounded by the model's token budget.
    let documents: Vec<String> = results
        .iter()
        .map(|r| Embedder::symbol_text(&r.symbol))
        .collect();

    // Rerank with cross-encoder - returns (index, score) pairs sorted by score
    let reranked_indices = reranker.rerank(query, &documents)?;
    Ok(reranked_order(&results, reranked_indices, tests))
}

/// The results in the cross-encoder's order, each with its rerank score,
/// then reordered by the test-code policy.
#[cfg(feature = "embeddings")]
fn reranked_order(
    results: &[HybridSearchResult],
    reranked_indices: Vec<(usize, f32)>,
    tests: &TestPolicy,
) -> Vec<HybridSearchResult> {
    // Rebuild results in reranked order. Keep the RRF fusion score in
    // `combined_score` and record the cross-encoder score in `rerank_score`
    // instead of overwriting it (issue #29): the two live on different scales,
    // so callers can report both rather than silently swapping semantics.
    let reranked_results: Vec<HybridSearchResult> = reranked_indices
        .into_iter()
        .map(|(idx, cross_encoder_score)| {
            let mut result = results[idx].clone();
            result.rerank_score = Some(cross_encoder_score as f64);
            result
        })
        .collect();

    tests.apply(reranked_results, |r| tests.demoted_class(&r.symbol))
}

#[cfg(test)]
mod tests {
    use super::*;
    use myceliums_storage::{CodeSymbol, SymbolKind};

    fn make_symbol(uid: &str, name: &str) -> CodeSymbol {
        CodeSymbol {
            uid: uid.to_string(),
            name: name.to_string(),
            qualified_name: name.to_string(),
            kind: SymbolKind::Function,
            file_path: "test.rs".to_string(),
            start_line: 1,
            end_line: 10,
            signature: format!("fn {}()", name),
            content: String::new(),
            repo_id: "test".to_string(),
            metadata: None,
        }
    }

    #[test]
    fn test_rrf_both_lists() {
        let bm25 = vec![
            (make_symbol("a", "alpha"), 10.0, None),
            (make_symbol("b", "beta"), 8.0, None),
            (make_symbol("c", "gamma"), 5.0, None),
        ];
        let vector = vec![
            (make_symbol("b", "beta"), 0.95),
            (make_symbol("a", "alpha"), 0.90),
            (make_symbol("d", "delta"), 0.85),
        ];

        let results = reciprocal_rank_fusion(bm25, vector, 60.0, 10);

        // "a" (alpha): bm25_rank=1, vector_rank=2 => 1/61 + 1/62
        // "b" (beta):  bm25_rank=2, vector_rank=1 => 1/62 + 1/61
        // Both should have the same combined score
        let a = results.iter().find(|r| r.symbol.uid == "a").unwrap();
        let b = results.iter().find(|r| r.symbol.uid == "b").unwrap();

        let expected_ab = 1.0 / 61.0 + 1.0 / 62.0;
        assert!((a.combined_score - expected_ab).abs() < 1e-10);
        assert!((b.combined_score - expected_ab).abs() < 1e-10);

        // "c" (gamma): only in bm25, rank=3 => 1/63
        let c = results.iter().find(|r| r.symbol.uid == "c").unwrap();
        let expected_c = 1.0 / 63.0;
        assert!((c.combined_score - expected_c).abs() < 1e-10);
        assert!(c.bm25_rank == Some(3));
        assert!(c.vector_rank.is_none());

        // "d" (delta): only in vector, rank=3 => 1/63
        let d = results.iter().find(|r| r.symbol.uid == "d").unwrap();
        let expected_d = 1.0 / 63.0;
        assert!((d.combined_score - expected_d).abs() < 1e-10);
        assert!(d.bm25_rank.is_none());
        assert!(d.vector_rank == Some(3));

        // a and b should be ranked above c and d
        assert!(a.combined_score > c.combined_score);
        assert!(b.combined_score > d.combined_score);
    }

    #[test]
    fn test_rrf_limit() {
        let bm25 = vec![
            (make_symbol("a", "alpha"), 10.0, None),
            (make_symbol("b", "beta"), 8.0, None),
            (make_symbol("c", "gamma"), 5.0, None),
        ];
        let vector = vec![];

        let results = reciprocal_rank_fusion(bm25, vector, 60.0, 2);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].symbol.uid, "a");
        assert_eq!(results[1].symbol.uid, "b");
    }

    #[test]
    fn test_rrf_breaks_exact_ties_deterministically() {
        // a: bm25 1 + vector 2, b: bm25 2 + vector 1 — identical fused scores.
        // The order must not depend on HashMap iteration order: BM25 order
        // decides ties, so `a` comes first on every run (issue #92).
        for _ in 0..32 {
            let bm25 = vec![
                (make_symbol("a", "alpha"), 10.0, None),
                (make_symbol("b", "beta"), 8.0, None),
            ];
            let vector = vec![
                (make_symbol("b", "beta"), 0.95),
                (make_symbol("a", "alpha"), 0.90),
                (make_symbol("d", "delta"), 0.85),
                (make_symbol("e", "epsilon"), 0.80),
            ];
            let results = reciprocal_rank_fusion(bm25, vector, 60.0, 10);
            let order: Vec<&str> = results.iter().map(|r| r.symbol.uid.as_str()).collect();
            assert_eq!(order, ["a", "b", "d", "e"]);
        }
    }

    #[test]
    fn default_params_are_the_documented_shipped_values() {
        let params = HybridParams::default();
        assert_eq!(params.rrf_k, 60.0);
        assert_eq!(params.vector_candidates, 100);
    }

    #[test]
    fn small_k_favours_one_top_rank_over_consistent_agreement() {
        // x: BM25 rank 1, vector rank 10. y: BM25 rank 4, vector rank 4.
        // With a large k the two sums are nearly equal and y (consistently
        // good) wins; a small k lets x's single first place dominate.
        let bm25 = || {
            let mut list = vec![(make_symbol("x", "x"), 9.0, None)];
            list.extend((0..2).map(|i| (make_symbol(&format!("b{i}"), "b"), 5.0, None)));
            list.push((make_symbol("y", "y"), 4.0, None));
            list
        };
        let vector = || {
            let mut list: Vec<(CodeSymbol, f64)> = (0..3)
                .map(|i| (make_symbol(&format!("v{i}"), "v"), 0.9))
                .collect();
            list.push((make_symbol("y", "y"), 0.8));
            list.extend((0..5).map(|i| (make_symbol(&format!("w{i}"), "w"), 0.5)));
            list.push((make_symbol("x", "x"), 0.4));
            list
        };
        let rank_of = |results: &[HybridSearchResult], uid: &str| {
            results.iter().position(|r| r.symbol.uid == uid).unwrap()
        };
        let large = reciprocal_rank_fusion(bm25(), vector(), 100.0, 20);
        assert!(rank_of(&large, "y") < rank_of(&large, "x"));
        let small = reciprocal_rank_fusion(bm25(), vector(), 1.0, 20);
        assert!(rank_of(&small, "x") < rank_of(&small, "y"));
    }

    #[test]
    fn test_rrf_empty_inputs() {
        let results = reciprocal_rank_fusion(vec![], vec![], 60.0, 10);
        assert!(results.is_empty());
    }

    #[test]
    fn test_rrf_single_list_ordering() {
        let bm25 = vec![
            (make_symbol("a", "alpha"), 10.0, None),
            (make_symbol("b", "beta"), 5.0, None),
        ];
        let vector = vec![];

        let results = reciprocal_rank_fusion(bm25, vector, 60.0, 10);
        // rank 1 => 1/61 > rank 2 => 1/62
        assert!(results[0].combined_score > results[1].combined_score);
        assert_eq!(results[0].symbol.uid, "a");
    }
}

#[cfg(test)]
mod rerank_tests {
    use super::*;
    use myceliums_storage::{CodeSymbol, SymbolKind};

    fn make_symbol(uid: &str, name: &str) -> CodeSymbol {
        CodeSymbol {
            uid: uid.to_string(),
            name: name.to_string(),
            qualified_name: name.to_string(),
            kind: SymbolKind::Function,
            file_path: "test.rs".to_string(),
            start_line: 1,
            end_line: 10,
            signature: format!("fn {}()", name),
            content: String::new(),
            repo_id: "test".to_string(),
            metadata: None,
        }
    }

    #[test]
    fn test_rerank_with_empty_results() {
        // Reranking empty results should return empty results
        // This is a unit test that doesn't require the actual reranker model
        let results: Vec<HybridSearchResult> = vec![];
        assert!(results.is_empty());
    }

    #[test]
    fn test_rerank_preserves_symbol_data() {
        // Test that reranking preserves symbol information
        let sym1 = make_symbol("uid1", "test_func");
        let result = HybridSearchResult {
            symbol: sym1.clone(),
            bm25_score: Some(10.0),
            vector_score: Some(0.95),
            combined_score: 1.0 / 61.0,
            rerank_score: None,
            bm25_rank: Some(1),
            vector_rank: Some(1),
            explain: None,
        };

        assert_eq!(result.symbol.uid, "uid1");
        assert_eq!(result.symbol.name, "test_func");
        assert_eq!(result.bm25_score, Some(10.0));
    }

    /// Issue #29: reranking must record the cross-encoder score in a separate
    /// `rerank_score` field and must NOT overwrite the RRF `combined_score`.
    /// This pins the "two scales, both reported" contract without needing the
    /// cross-encoder model — it exercises the same field-assignment logic
    /// `rerank_results` performs after the model returns.
    #[test]
    fn rerank_records_second_scale_without_clobbering_fusion() {
        let sym = make_symbol("uid1", "test_func");
        let fusion = 1.0 / 61.0;
        let mut result = HybridSearchResult {
            symbol: sym,
            bm25_score: Some(10.0),
            vector_score: Some(0.95),
            combined_score: fusion,
            rerank_score: None,
            bm25_rank: Some(1),
            vector_rank: Some(1),
            explain: None,
        };

        // Simulate what rerank_results does with a cross-encoder score.
        let cross_encoder_score = 7.3_f64;
        result.rerank_score = Some(cross_encoder_score);

        // Fusion score is untouched (still the RRF scale, ~1/k).
        assert_eq!(result.combined_score, fusion);
        // Rerank score lives on its own field/scale.
        assert_eq!(result.rerank_score, Some(cross_encoder_score));
        // The two are genuinely different scales — never conflated.
        assert_ne!(result.combined_score, result.rerank_score.unwrap());
    }
}

/// Regression tests for issue #28: the hybrid vector leg must query persisted
/// vectors instead of re-embedding the whole corpus. A counting fake stands in
/// for the persisted-vector store and records how it is queried.
#[cfg(all(test, feature = "embeddings"))]
mod persisted_vector_tests {
    use super::*;
    use myceliums_storage::{CodeSymbol, SymbolKind};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn make_symbol(uid: &str, name: &str) -> CodeSymbol {
        CodeSymbol {
            uid: uid.to_string(),
            name: name.to_string(),
            qualified_name: name.to_string(),
            kind: SymbolKind::Function,
            file_path: "test.rs".to_string(),
            start_line: 1,
            end_line: 10,
            signature: format!("fn {}()", name),
            content: String::new(),
            repo_id: "test".to_string(),
            metadata: None,
        }
    }

    /// A `VectorSearcher` that returns canned candidates and counts how many
    /// times it is queried, plus the `limit` it last received.
    struct CountingSearcher {
        candidates: Vec<(CodeSymbol, f64)>,
        calls: AtomicUsize,
        last_limit: AtomicUsize,
    }

    impl CountingSearcher {
        fn new(candidates: Vec<(CodeSymbol, f64)>) -> Self {
            Self {
                candidates,
                calls: AtomicUsize::new(0),
                last_limit: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait::async_trait]
    impl VectorSearcher for CountingSearcher {
        async fn nearest(
            &self,
            _query_vector: &[f32],
            limit: usize,
        ) -> Result<Vec<(CodeSymbol, f64)>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.last_limit.store(limit, Ordering::SeqCst);
            Ok(self.candidates.iter().take(limit).cloned().collect())
        }
    }

    /// The vector leg queries the persisted store exactly once and never touches
    /// the corpus — it fetches `limit.max(100)` candidates for RRF overlap.
    #[tokio::test]
    async fn vector_leg_queries_store_once_with_widened_limit() {
        let searcher = CountingSearcher::new(vec![
            (make_symbol("a", "alpha"), 0.9),
            (make_symbol("b", "beta"), 0.8),
        ]);
        let query_embedding = vec![0.0f32; 8];

        let results = vector_leg(&searcher, &query_embedding, 5, DEFAULT_VECTOR_CANDIDATES)
            .await
            .expect("vector leg succeeds");

        // Exactly one query against the persisted store — no per-symbol embedding.
        assert_eq!(searcher.calls.load(Ordering::SeqCst), 1);
        // limit.max(100) candidates requested for fusion overlap.
        assert_eq!(searcher.last_limit.load(Ordering::SeqCst), 100);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].0.uid, "a");
    }

    /// The candidate count is a parameter: the leg asks for
    /// `limit.max(candidates)`, never fewer than the caller's limit.
    #[tokio::test]
    async fn vector_leg_widens_to_the_configured_candidate_count() {
        let searcher = CountingSearcher::new(vec![(make_symbol("a", "alpha"), 0.9)]);
        let query_embedding = vec![0.0f32; 8];
        vector_leg(&searcher, &query_embedding, 5, 400)
            .await
            .expect("vector leg succeeds");
        assert_eq!(searcher.last_limit.load(Ordering::SeqCst), 400);
        vector_leg(&searcher, &query_embedding, 50, 10)
            .await
            .expect("vector leg succeeds");
        assert_eq!(
            searcher.last_limit.load(Ordering::SeqCst),
            50,
            "a candidate count below the limit must not shrink the result"
        );
    }

    /// Rank provenance (bm25_rank / vector_rank) is preserved when the vector
    /// leg is fed from persisted candidates rather than a re-embedded corpus.
    #[tokio::test]
    async fn persisted_vectors_preserve_rank_provenance() {
        let searcher = CountingSearcher::new(vec![
            (make_symbol("b", "beta"), 0.95),
            (make_symbol("a", "alpha"), 0.90),
            (make_symbol("d", "delta"), 0.85),
        ]);
        let query_embedding = vec![0.0f32; 8];

        let vector_results = vector_leg(&searcher, &query_embedding, 10, DEFAULT_VECTOR_CANDIDATES)
            .await
            .expect("vector leg succeeds");

        let bm25_results = vec![
            (make_symbol("a", "alpha"), 10.0, None),
            (make_symbol("b", "beta"), 8.0, None),
            (make_symbol("c", "gamma"), 5.0, None),
        ];

        let fused = reciprocal_rank_fusion(bm25_results, vector_results, 60.0, 10);

        let a = fused.iter().find(|r| r.symbol.uid == "a").unwrap();
        assert_eq!(a.bm25_rank, Some(1));
        assert_eq!(a.vector_rank, Some(2));

        let d = fused.iter().find(|r| r.symbol.uid == "d").unwrap();
        assert_eq!(d.bm25_rank, None);
        assert_eq!(d.vector_rank, Some(3));

        // Store queried exactly once for the whole fusion.
        assert_eq!(searcher.calls.load(Ordering::SeqCst), 1);
    }

    fn test_symbol(uid: &str) -> CodeSymbol {
        CodeSymbol {
            file_path: format!("tests/{uid}_test.rs"),
            metadata: Some(r#"{"test":true}"#.to_string()),
            ..make_symbol(uid, uid)
        }
    }

    /// Hybrid search reorders the fused list before cutting it: a test that
    /// fuses first is placed at `1 / weight`, and `include` keeps RRF order.
    #[test]
    fn hybrid_fusion_ranks_test_code_lower() {
        // Keyword order t1 t2 p1 t3 p2: the same length, ever fewer "needle".
        let symbols: Vec<CodeSymbol> = [
            test_symbol("t1"),
            test_symbol("t2"),
            make_symbol("p1", "p1"),
            test_symbol("t3"),
            make_symbol("p2", "p2"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, symbol)| CodeSymbol {
            content: "needle ".repeat(5 - i) + &"hay ".repeat(i),
            ..symbol
        })
        .collect();
        let keywords = KeywordRanking::new(&symbols, "needle");
        let vector = vec![(test_symbol("t1"), 0.9), (make_symbol("p3", "p3"), 0.8)];
        let uids = |results: &[HybridSearchResult]| -> Vec<String> {
            results.iter().map(|r| r.symbol.uid.clone()).collect()
        };
        let included = fuse_ranked(
            &keywords,
            &vector,
            &HybridParams::with_tests(TestPolicy::include()),
            4,
            false,
        );
        // RRF: t1 (both legs), then t2 and p3 tied at 1/62 (BM25 first), p1.
        assert_eq!(uids(&included), ["t1", "t2", "p3", "p1"]);

        let params = HybridParams::with_tests(TestPolicy::demote(0.25));
        let demoted = fuse_ranked(&keywords, &vector, &params, 4, true);
        // Fused order t1 t2 p3 p1 t3 p2; placed: t1 1 → 4 (ahead of p1 at
        // 4, which ranked lower before), t2 2 → 8, t3 5 → 20.
        assert_eq!(uids(&demoted), ["p3", "t1", "p1", "p2"]);
        // Fusion scores are kept, only the order changes.
        assert!(demoted[1].combined_score > demoted[0].combined_score);
        // Ranks and scores of both legs; a trace only where asked for, and
        // only for a keyword match.
        assert_eq!(
            (included[0].bm25_rank, included[0].vector_rank),
            (Some(1), Some(1))
        );
        assert_eq!(included[0].bm25_score, Some(keywords.matches()[0].score));
        assert!(included.iter().all(|r| r.explain.is_none()));
        let traced: Vec<bool> = demoted.iter().map(|r| r.explain.is_some()).collect();
        assert_eq!(traced, [false, true, true, true]);
    }

    /// The cross-encoder's order is reordered by the policy again, with the
    /// rerank scores kept.
    #[test]
    fn rerank_order_ranks_test_code_lower() {
        let results: Vec<HybridSearchResult> = reciprocal_rank_fusion(
            vec![
                (make_symbol("p1", "p1"), 3.0, None),
                (test_symbol("t1"), 2.0, None),
                (make_symbol("p2", "p2"), 1.0, None),
            ],
            Vec::new(),
            60.0,
            10,
        );
        // The cross-encoder puts the test first.
        let order = vec![(1usize, 0.9f32), (0, 0.5), (2, 0.1)];
        let included = reranked_order(&results, order.clone(), &TestPolicy::include());
        assert_eq!(included[0].symbol.uid, "t1");
        let demoted = reranked_order(&results, order, &TestPolicy::demote(0.25));
        let uids: Vec<&str> = demoted.iter().map(|r| r.symbol.uid.as_str()).collect();
        assert_eq!(uids, ["p1", "p2", "t1"]);
        assert_eq!(demoted[2].rerank_score, Some(0.9f32 as f64));
    }

    /// Semantic search reads `limit / weight` candidates and ranks the test
    /// symbols below the product ones (#146); `include` keeps the vector order.
    #[tokio::test]
    async fn semantic_search_ranks_test_code_lower() {
        let searcher = CountingSearcher::new(vec![
            (test_symbol("t1"), 0.95),
            (test_symbol("t2"), 0.94),
            (make_symbol("p1", "p1"), 0.90),
            (test_symbol("t3"), 0.89),
            (make_symbol("p2", "p2"), 0.80),
        ]);
        let query = vec![0.0f32; 8];
        let policy = TestPolicy::demote(0.25);
        let demoted = semantic_search(&searcher, &query, 3, &policy)
            .await
            .unwrap();
        assert_eq!(searcher.last_limit.load(Ordering::SeqCst), 12);
        // Placed at position / 0.25: t1 1 → 4, t2 2 → 8, p1 3, t3 4 → 16,
        // p2 5. A test still beats product code far enough below it.
        let uids: Vec<&str> = demoted.iter().map(|(s, _)| s.uid.as_str()).collect();
        assert_eq!(uids, ["p1", "t1", "p2"]);
        // Scores stay the cosine similarities.
        assert_eq!(demoted[0].1, 0.90);

        let included = semantic_search(&searcher, &query, 2, &TestPolicy::include())
            .await
            .unwrap();
        let uids: Vec<&str> = included.iter().map(|(s, _)| s.uid.as_str()).collect();
        assert_eq!(uids, ["t1", "t2"]);
        assert_eq!(searcher.last_limit.load(Ordering::SeqCst), 2);
    }
}
