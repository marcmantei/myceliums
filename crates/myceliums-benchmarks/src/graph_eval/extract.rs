//! What myceliums extracts from a fixture: run the production analyzer into a
//! scratch store and read back symbols, CALLS edges and doc MENTIONS edges.
//!
//! This is the same `Analyzer::analyze` path `myc analyze` takes, with
//! embeddings off — they play no part in symbols or call edges.

use anyhow::{Context, Result};
use myceliums_core::scip::ScipReport;
use myceliums_core::{Analyzer, DocMentionStats};
use myceliums_storage::{CodeSymbol, Relationship, RelationshipKind, Store};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Symbols, CALLS, LEADS_TO, OVERRIDES and doc MENTIONS edges of one analyzed
/// tree.
#[derive(Debug, Clone, Default)]
pub struct Extraction {
    pub symbols: Vec<CodeSymbol>,
    pub calls: Vec<Relationship>,
    /// Which methods override which (#190): dispatch is derived from these
    /// and the CALLS edges. Not part of the CALLS scores.
    pub overrides: Vec<Relationship>,
    /// What is used without a call (#220). Not part of the CALLS scores.
    pub leads: Vec<Relationship>,
    /// Wall time of the analysis, in seconds.
    pub analysis_secs: f64,
    /// MENTIONS edges from docs and doc comments (#180).
    pub mentions: Vec<Relationship>,
    /// What became of the doc mentions (#180).
    pub doc_stats: Option<DocMentionStats>,
    /// What became of the SCIP index (#219).
    pub scip: ScipReport,
}

/// Analyze `root` into a temporary store and return what was extracted.
///
/// Symbol paths are relative to `root`. Nothing is written outside the
/// temporary directory, which is removed on return.
pub async fn extract(root: &Path) -> Result<Extraction> {
    extract_with_scip(root, None).await
}

/// The same with the SCIP index of the tree, when there is one (#219).
pub async fn extract_with_scip(root: &Path, index: Option<PathBuf>) -> Result<Extraction> {
    let scratch = tempfile::tempdir().context("creating a scratch store directory")?;
    let store = Store::open(&scratch.path().join("db"), "graph-eval")
        .await
        .context("opening the scratch store")?;
    let analyzer = Analyzer::new(store, root.to_path_buf())
        .set_skip_embeddings(true)
        .with_scip(index.into_iter().collect());
    let started = std::time::Instant::now();
    let result = analyzer
        .analyze()
        .await
        .with_context(|| format!("analyzing {}", root.display()))?;
    let analysis_secs = started.elapsed().as_secs_f64();
    let store = analyzer.store();
    let symbols = store.get_symbols().await.context("reading symbols")?;
    let mut calls = Vec::new();
    let mut leads = Vec::new();
    let mut overrides = Vec::new();
    let mut mentions = Vec::new();
    let relationships = store.get_relationships().await;
    for r in relationships.context("reading relationships")? {
        match r.kind {
            RelationshipKind::Calls => calls.push(r),
            RelationshipKind::LeadsTo => leads.push(r),
            RelationshipKind::Overrides => overrides.push(r),
            RelationshipKind::Mentions => mentions.push(r),
            _ => {}
        }
    }
    let doc_stats = DocMentionStats::load(store).await.ok().flatten();
    Ok(Extraction {
        symbols,
        calls,
        overrides,
        leads,
        mentions,
        doc_stats,
        analysis_secs,
        scip: result.scip,
    })
}

/// Analyses of real checkouts, each tree analyzed once per run: the Java
/// CALLS sets and the doc-mention sets share one analysis of
/// spring-framework.
#[derive(Default)]
pub struct ExtractionCache {
    extractions: HashMap<PathBuf, Extraction>,
    scip_dir: Option<PathBuf>,
}

impl ExtractionCache {
    /// Analyses that use the SCIP index `<name of the checkout>.scip` in `dir`.
    pub fn with_scip(dir: PathBuf) -> Self {
        Self {
            scip_dir: Some(dir),
            ..Self::default()
        }
    }

    /// The extraction of `root`, analyzing it on first use.
    pub async fn get(&mut self, root: &Path) -> Result<&Extraction> {
        if !self.extractions.contains_key(root) {
            let index = self.scip_dir.as_ref().zip(root.file_name());
            let index = index.map(|(dir, name)| dir.join(name).with_extension("scip"));
            let extraction = extract_with_scip(root, index.filter(|i| i.is_file())).await?;
            self.extractions.insert(root.to_path_buf(), extraction);
        }
        Ok(&self.extractions[root])
    }
}
