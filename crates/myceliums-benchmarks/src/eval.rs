//! Retrieval-quality evaluation: how well does search actually find the right code?
//!
//! The harness answers one question with numbers instead of opinion — given a
//! query an agent would realistically type, does the engine return the symbol
//! that answers it, and how near the top?
//!
//! - [`golden_set`] — the labelled ground truth (`golden/queries.json`).
//! - [`corpus`] — the fixture sources parsed into searchable symbols.
//! - [`models`] — the embedding index the model-backed modes search, built and
//!   queried through the production code paths; weights download only on
//!   explicit opt-in.
//! - [`metrics`] — recall@k, hit@k, reciprocal rank, nDCG@k, R-precision.
//! - [`evaluator`] — runs a [`evaluator::SearchMode`] over the golden set and scores it.
//! - [`bootstrap`] — paired bootstrap confidence intervals for differences.
//! - [`report`] — the report/baseline file format and mode-vs-mode comparisons.
//! - [`gate`] — the CI decision rule against the recorded baseline.
//! - [`real_repos`] — the held-out real-repository query set (#95), its
//!   dev/held-out split and the pinned checkouts it is scored on.
//! - [`prompts`] — labelled prompts to a coding agent in the same repositories
//!   (#218).
//! - [`sweep`] — tuning hybrid search on dev and confirming on held-out.
//! - [`demotion_sweep`] — tuning the test-code demotion weight the same way
//!   (#146).
//!
//! Run it with `cargo run -p myceliums-benchmarks --bin retrieval-eval`; add
//! `-- --allow-model-download` (or set `MYC_EVAL_MODELS=1`) to score the
//! semantic, hybrid and hybrid+rerank modes as well.
//!
//! The lexical mode is offline and deterministic: it parses in-repo fixtures and
//! its ranking depends only on the corpus and the query text. The model-backed
//! modes are reproducible on one platform; see `benchmarks/METHODOLOGY.md` for
//! what that does and does not guarantee across platforms.

pub mod bootstrap;
pub mod corpus;
pub mod demotion_sweep;
pub mod evaluator;
pub mod exact_vs_ann;
pub mod gate;
pub mod golden_set;
pub mod long_symbols;
pub mod metrics;
pub mod models;
pub mod prompts;
pub mod real_repos;
pub mod report;
pub mod sweep;

/// Guards on the committed `golden/baseline.json` — tests only, no public API.
#[cfg(test)]
mod baseline;

pub use evaluator::{
    evaluate, evaluate_queries, Metric, MetricValues, ModeScore, QueryScore, Retrieval, SearchMode,
    RANKING_DEPTH, RECALL_CUTOFFS,
};
pub use golden_set::{GoldenQuery, GoldenSet, QueryIntent, SymbolRef};
pub use metrics::{
    hit_at_k, mean, mrr, ndcg_at_k, r_precision, recall_at_k, reciprocal_rank, RelevantSet,
};
