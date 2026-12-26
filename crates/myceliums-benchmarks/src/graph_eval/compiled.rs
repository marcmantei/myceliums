//! How the call edges compare with those of a compiler (#219).
//!
//! A SCIP index says for every name in a file which definition it means. With
//! one, the calls in the files it explains get the compiler's edges. So the
//! edges found without it can be counted: which ones the compiler confirms,
//! and which ones it has besides. Nobody has to label them by hand; an edge
//! about which the index says nothing counts as confirmed, because it stays.

use super::extract::{extract, Extraction, ExtractionCache};
use super::held_out::{pinned_checkout, HeldOutSet};
use anyhow::Result;
use myceliums_core::CallResolution;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

/// The edges of one repository, in the files its index explains.
#[derive(Debug, Default)]
pub struct Compared {
    pub repo: String,
    /// Files whose names the index explains.
    pub files: usize,
    /// Per label, the edges found without the index: how many there are, and
    /// how many are left with it.
    pub own: BTreeMap<&'static str, (usize, usize)>,
    /// Edges found only with the index.
    pub added: usize,
    /// Seconds of the analysis without the index, and with it.
    pub secs: (f64, f64),
}

/// The checkouts of `set` that have an index in `with_index`, analyzed without
/// it and with it.
pub async fn run(
    set: &HeldOutSet,
    repos_dir: &Path,
    with_index: &mut ExtractionCache,
) -> Result<Vec<Compared>> {
    let mut compared = Vec::new();
    for (repo, pin) in &set.repos {
        let Ok(dir) = pinned_checkout(repos_dir, repo, pin) else {
            continue;
        };
        let compiled = with_index.get(&dir).await?;
        if !compiled.scip.files.is_empty() {
            let own = extract(&dir).await?;
            compared.push(compare(repo, &own, compiled));
        }
    }
    Ok(compared)
}

fn compare(repo: &str, own: &Extraction, compiled: &Extraction) -> Compared {
    let files: BTreeSet<&str> = compiled.scip.files.iter().map(String::as_str).collect();
    let own_edges = edges(own, &files);
    let compiled_edges = edges(compiled, &files);
    let mut compared = Compared {
        repo: repo.to_string(),
        files: files.len(),
        secs: (own.analysis_secs, compiled.analysis_secs),
        ..Compared::default()
    };
    for (edge, label) in &own_edges {
        let (all, left) = compared.own.entry(label).or_default();
        *all += 1;
        *left += usize::from(compiled_edges.contains_key(edge));
    }
    let is_new = |edge: &&Edge| !own_edges.contains_key(*edge);
    compared.added = compiled_edges.keys().filter(is_new).count();
    compared
}

/// Caller and callee, each as `file:qualified name:line`: ids differ between
/// two analyses.
type Edge = (String, String);

/// The call edges from functions in `files`, with their labels.
fn edges(extraction: &Extraction, files: &BTreeSet<&str>) -> BTreeMap<Edge, &'static str> {
    let symbols: BTreeMap<&str, _> = extraction
        .symbols
        .iter()
        .map(|symbol| (symbol.uid.as_str(), symbol))
        .collect();
    let place = |uid: &str| {
        let symbol = symbols.get(uid)?;
        Some(format!(
            "{}:{}:{}",
            symbol.file_path, symbol.qualified_name, symbol.start_line
        ))
    };
    let from_files = extraction.calls.iter().filter(|call| {
        let caller = symbols.get(call.source_uid.as_str());
        caller.is_some_and(|caller| files.contains(caller.file_path.as_str()))
    });
    from_files
        .filter_map(|call| {
            let label = CallResolution::from_metadata(&call.metadata)?.label();
            Some(((place(&call.source_uid)?, place(&call.target_uid)?), label))
        })
        .collect()
}

pub fn markdown(compared: &[Compared]) -> String {
    let mut out = String::from(
        "\n### Call edges against a compiler's\n\n\
         In the files a SCIP index explains: the edges found without it, how many of them the \
         compiler confirms, and how many more it has.\n\n\
         | Repository | Files | Label | Edges without the index | Confirmed | Precision |\n\
         |---|---:|---|---:|---:|---:|\n",
    );
    for repo in compared {
        let total = repo
            .own
            .values()
            .fold((0, 0), |sum, own| (sum.0 + own.0, sum.1 + own.1));
        let rows = repo.own.iter().map(|(label, own)| (*label, *own));
        for (label, (all, left)) in rows.chain([("**all**", total)]) {
            let _ = writeln!(
                out,
                "| {} | {} | {label} | {all} | {left} | {:.3} |",
                repo.repo,
                repo.files,
                left as f64 / all.max(1) as f64
            );
        }
    }
    out.push_str(
        "\n| Repository | Edges with the index | Of these found without it | Recall | Seconds without, with |\n\
         |---|---:|---:|---:|---:|\n",
    );
    for repo in compared {
        let left: usize = repo.own.values().map(|(_, left)| left).sum();
        let _ = writeln!(
            out,
            "| {} | {} | {left} | {:.3} | {:.2}, {:.2} |",
            repo.repo,
            left + repo.added,
            left as f64 / (left + repo.added).max(1) as f64,
            repo.secs.0,
            repo.secs.1
        );
    }
    out
}
