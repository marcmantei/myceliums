//! # myceliums-core
//!
//! Code intelligence core for the Myceliums knowledge engine.
//!
//! This crate provides tree-sitter-based parsing, call-graph construction,
//! community detection, impact analysis, and hybrid search over codebases.
//!
//! ## Getting Started
//!
//! ```rust,no_run
//! use myceliums_core::{Analyzer, ProjectConfig};
//! use myceliums_storage::Store;
//! use std::path::{Path, PathBuf};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! // 1. Open a store (LanceDB-backed)
//! let store = Store::open(Path::new("/tmp/myceliums-data"), "my-repo-id").await?;
//!
//! // 2. Build an analyzer for your repository
//! let repo = PathBuf::from("/path/to/repo");
//! let analyzer = Analyzer::new(store, repo);
//!
//! // 3. Run full analysis (parsing + call-graph + embeddings)
//! let result = analyzer.analyze().await?;
//! println!("Indexed {} symbols across {} files", result.symbol_count, result.file_count);
//!
//! // 4. Search the indexed symbols
//! let symbols = analyzer.store().get_symbols().await?;
//! let ranking = myceliums_core::KeywordRanking::new(&symbols, "authenticate user");
//! for hit in ranking.matches().iter().take(10) {
//!     println!("{} (score {:.2})", hit.symbol.name, hit.score);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! ## Service Layer
//!
//! [`GraphService`] is the entry point for transport adapters (MCP tools, HTTP
//! handlers, CLI commands). It owns store lifecycle — one
//! `myceliums_storage::Store` per repository per process, opened lazily and
//! cached — keeps each repository's graph tables (symbols, relationships,
//! files, communities, processes) in memory after the first read (bounded by
//! [`GraphCacheLimits`]; [`GraphService::graph`] hands out one consistent
//! snapshot per call), resolves
//! repository ids, and provides the read-and-stitch routines handlers used to
//! duplicate. Call [`GraphService::invalidate`] after rewriting or deleting an
//! index; writes by other processes are detected from the on-disk state.
//!
//! ```rust,no_run
//! use myceliums_core::GraphService;
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let service = GraphService::new("/tmp/myceliums-data");
//! let repo_id = service.resolve_repo_id(None)?;
//!
//! // Symbol plus the graph edges that reach it, as a `SymbolContext`.
//! let context = service.get_symbol_context(&repo_id, "authenticate").await?;
//! println!("{} called by {:?}", context.symbol.name, context.callers);
//! # Ok(())
//! # }
//! ```
//!
//! Prefer `GraphService` over opening a store directly: handlers that do their
//! own `Store::open` bypass the cache and leak a second handle per call. See
//! the [`service`] module for the full API.
//!
//! ## Feature Flags
//!
//! | Feature | Default | Description |
//! |---------|---------|-------------|
//! | `embeddings` | **yes** | Enables fastembed-based semantic search and reranking |
//! | `pdf` | no | Enables PDF-to-markdown conversion via `opendataloader-pdf` CLI |
//!
//! Disabling `embeddings` removes the `embeddings` module (vector generation
//! needs `fastembed`) but keeps [`embedding_stats`]: a BM25-only build can still
//! open an index built with embeddings, and must be able to read its accounting
//! to warn that vectors are missing.

#![warn(missing_docs)]

// ── Public modules ───────────────────────────────────────────────────

pub mod adr;
/// File discovery, parsing and the full analysis pipeline ([`Analyzer`]).
pub mod analyzer;
pub mod arch_diagram;
pub mod arch_lint;
pub mod cache;
/// Degree, betweenness, closeness and eigenvector centrality.
pub mod centrality;
pub mod codeowners;
/// Leiden community detection and community labels.
pub mod community;
pub mod config;
pub mod contracts;
pub mod cross_repo;
/// Dependency cycle detection.
pub mod cycles;
/// Ranking test code below product code in search (#146).
pub mod demotion;
/// File dependencies and module coupling metrics.
pub mod dependencies;
pub mod dispatch;
pub mod doc_mentions;
pub mod drift;
pub mod dsl;
pub mod email;
// `embedding_stats` is deliberately *not* gated on `embeddings` while
// `embeddings` is: the two answer different questions. `embeddings` generates
// vectors and needs the ONNX runtime, so it only exists when the feature is on.
// `embedding_stats` only *reports* how completely an index was embedded — it
// depends on `Store` and `serde` alone. A BM25-only build still opens indexes
// built elsewhere with embeddings, and must be able to read their accounting to
// warn that vectors are missing. Gating it would make that warning unreadable
// exactly where it matters most.
pub mod embedding_stats;
#[cfg(feature = "embeddings")]
pub mod embeddings;
pub mod error;
pub mod explore;
pub mod file_guard;
pub mod freshness;
pub mod gaps;
pub mod git_metadata;
pub mod git_read;
pub mod global_config;
/// Symbols with an unusually high number of relationships.
pub mod god_nodes;
pub mod graphml_export;
pub mod hotspot_score;
pub mod http_guard;
pub mod hybrid_search;
pub mod imap;
pub mod impact;
#[cfg(feature = "embeddings")]
pub mod index_build;
pub mod index_scope;
pub mod leads_to;
pub mod llm;
pub mod lock;
pub mod mbox;
pub mod mentions;
pub mod mermaid_export;
pub mod name_refs;
pub mod navigation;
pub mod neo4j_export;
pub mod notebook;
pub mod ontology;
#[cfg(feature = "embeddings")]
pub mod other_checkouts;
pub mod parser;
#[cfg(feature = "pdf")]
pub mod pdf;
#[cfg(feature = "embeddings")]
pub mod pending_embeddings;
pub mod process;
pub mod progress;
#[cfg(feature = "embeddings")]
pub mod refresh;
pub mod rename;
pub mod scip;
pub mod scope_preview;
pub mod search;
pub mod search_repos;
pub mod service;
pub mod service_map;
pub mod snapshot;
pub mod staging;
/// Relationships that cross between otherwise separate communities.
pub mod surprising_connections;
pub mod text;
/// Timing of the analysis phases.
pub mod timing;
pub mod tokenize;
pub mod unused;
pub mod watch;
pub mod wiki_export;

// ── Internal modules (not part of the public API) ────────────────────

pub(crate) mod annotations;
// Without vectors nobody asks which checkouts belong together.
#[cfg_attr(not(feature = "embeddings"), allow(dead_code))]
pub(crate) mod checkout;
pub(crate) mod content;
pub(crate) mod implicit_use;
pub(crate) mod leiden;
pub(crate) mod resolver;
pub(crate) mod search_threads;
pub use resolver::{
    is_ambiguous_call, language_family, CallResolution, CallResolutionStats, JsProject, RustCrates,
    UnlinkedCall, UnlinkedReason, MAX_AMBIGUOUS_TARGETS,
};
#[allow(dead_code)]
pub(crate) mod ssa;

// ── Top-level re-exports ─────────────────────────────────────────────

pub use adr::{
    adr_path, link_decision_to_symbol, load_decisions, save_decision, AdrStatus, ArchDecisionRecord,
};
pub use analyzer::{
    compute_member_of_relationships, AnalysisCancelled, AnalysisResult, Analyzer, CancelCheck,
};
pub use arch_diagram::{
    generate_architecture_diagram, ArchDiagram, ServiceConnection, ServiceNode,
};
pub use arch_lint::{lint_architecture, LintFinding, LintReport, LintSeverity};
pub use cache::{check_cache, get_head_commit, CacheDecision, QueryCache};
pub use centrality::{compute_centrality, most_central, NodeCentrality};
pub use codeowners::{
    compute_ownership, parse_codeowners, FileOwnership, OwnershipEntry, OwnershipReport,
};
pub use community::{
    community_membership, compute_community_metrics, compute_uid_to_community_label,
    structural_modularity, CommunityBudget, CommunityCoupling, CommunityDetection,
    CommunityDetector, CommunityMetrics, CommunityOptions, CommunityPlan, CommunityState,
    CommunityStatus,
};
pub use config::ProjectConfig;
pub use contracts::{detect_contracts, ContractsReport};
pub use cycles::{detect_cycles, first_names, way_round, DependencyCycle};
pub use demotion::{TestPolicy, TestRanking, DEFAULT_TEST_WEIGHT};
pub use dependencies::{
    compute_file_dependencies, compute_module_coupling, FileDependency, ModuleCoupling,
};
pub use doc_mentions::DocMentionStats;
pub use drift::{detect_drift, drift_score, DriftReport};
pub use email::{parse_eml, parse_eml_file, EmailAttachment, ParsedEmail};
pub use embedding_stats::EmbeddingStats;
#[cfg(feature = "embeddings")]
pub use embeddings::{
    check_model_cache, download_status, embedder_for_index, embedding_cache_info,
    embedding_model_spec, embedding_stopped, get_embedder_for, get_reranker, index_embedding_meta,
    local_model_cached, local_model_code, reranker_spec, stop_embedding, BatchLimits, Chunking,
    DownloadStatus, EmbedInput, EmbedOptions, EmbedStats, Embedder, EmbeddingModelSpec,
    IndexEmbeddingMeta, IndexVectors, ModelCacheInfo, PreviousVectors, Reranker, RerankerSpec,
    SymbolChunk, TextTemplate, DEFAULT_LOCAL_EMBEDDING_MODEL, DEFAULT_RERANKER_MODEL,
    EMBEDDING_MODELS, LEGACY_LOCAL_EMBEDDING_MODEL, RERANKER_MODELS,
};
pub use error::MyceliumError;
pub use file_guard::{should_skip_file, FileSkipReason, LeftOut};
pub use freshness::{Freshness, FreshnessState};
pub use git_metadata::{GitMetadata, GitMetadataExtractor};
pub use global_config::GlobalConfig;
pub use god_nodes::{compute_god_nodes, GodNodeItem};
pub use graphml_export::export_graphml;
pub use hotspot_score::{commits_per_file, compute_hotspot_scores, HotspotItem, CHURN_COMMITS};
pub use hybrid_search::{
    attach_graph_edges, reciprocal_rank_fusion, GraphEdge, HybridExplain, HybridParams,
    HybridSearchResult, DEFAULT_RRF_K, DEFAULT_VECTOR_CANDIDATES,
};
#[cfg(feature = "embeddings")]
pub use hybrid_search::{
    hybrid_search, hybrid_search_explain, hybrid_search_with, rerank_results, semantic_search,
    VectorSearcher,
};
pub use impact::{detect_impact, run_git_diff, ImpactReport};
#[cfg(feature = "embeddings")]
pub use index_build::{
    remove_indexes_of_gone_worktrees, BuildOptions, BuildRecord, BuiltIndex, IndexBuild,
};
pub use lock::{AnalysisLock, LockOutcome};
pub use mbox::parse_mbox;
pub use mentions::{extract_mentions, extract_mentions_llm};
pub use mermaid_export::{export_mermaid, export_mermaid_with_communities, MermaidDiagramType};
pub use neo4j_export::export_neo4j_cypher;
pub use ontology::{EdgeType, EntityType, Ontology, Property};
#[cfg(feature = "embeddings")]
pub use other_checkouts::{CheckoutIndex, NewWorktree};
#[cfg(feature = "embeddings")]
pub use pending_embeddings::{
    embed_pending, pending_symbols, PendingOutcome, PendingProgress, PENDING_SLICE_SYMBOLS,
};
pub use process::{ProcessFilter, ProcessTracer};
pub use progress::{AnalysisPhase, EmbeddingProgress, ProgressReporter, SilentReporter};
#[cfg(feature = "embeddings")]
pub use refresh::{is_index_of_project, keeps_vectors, RefreshNeed, LONGEST_WAIT};
pub use rename::RenamePlan;
pub use search::{
    search_symbols, search_symbols_explain, search_symbols_ranked, KeywordMatch, KeywordRanking,
    PooledRanking, SearchExplain, TermScore,
};
pub use search_repos::{search_repos, RepoHit, ReposSearch};
/// Service layer: store lifecycle, repo resolution, and graph assembly for
/// transport adapters. See the crate-level "Service Layer" section.
pub use service::{
    GraphCacheLimits, GraphService, GraphTable, IndexFingerprint, RepoGraph, SymbolContext,
};
pub use service_map::{load_service_mappings, save_service_mapping, ServiceMapping};
pub use snapshot::{
    build_snapshot, diff_snapshots, list_snapshots, load_snapshot, load_snapshot_by_id,
    previous_snapshot, prune_snapshots, record_snapshot, save_snapshot, save_versioned_snapshot,
    snapshot_dir, snapshot_path, DiffEntry, GraphDiff, GraphSnapshot, SnapshotSummary,
    SNAPSHOTS_KEPT,
};
pub use staging::{
    delete_index, is_internal_entry, recover_leftovers, remove_index, Recovered, StagedIndex,
};
pub use surprising_connections::{compute_surprising_connections, SurprisingConnectionItem};
pub use timing::{Timer, TimingReport};
pub use wiki_export::{export_wiki, WikiExportConfig, WikiExportResult};
