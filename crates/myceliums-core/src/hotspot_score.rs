//! Quality hotspot scoring — composite refactoring priority metric.
//!
//! Combines graph centrality (betweenness), git churn (commit count),
//! and module instability into a single score that highlights symbols
//! which are both architecturally critical and frequently changed.

use crate::centrality::compute_centrality;
use crate::dependencies::compute_module_coupling;
use crate::error::Result;
use crate::git_read::git_read;
use myceliums_storage::{CodeSymbol, Relationship, SymbolKind};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

/// How many commits back the churn of a file is counted. What changed long
/// ago says little about the work to come.
pub const CHURN_COMMITS: u32 = 2000;

/// A single hotspot entry with its composite score and contributing metrics.
#[derive(Debug, Clone, Serialize)]
pub struct HotspotItem {
    /// Symbol uid.
    pub uid: String,
    /// Short name.
    pub name: String,
    /// Qualified name.
    pub qualified_name: String,
    /// Symbol kind.
    pub kind: String,
    /// Repository-relative file path.
    pub file_path: String,
    /// Composite hotspot score; higher is more in need of attention.
    pub score: f64,
    /// Degree centrality of the symbol.
    pub degree: f64,
    /// Betweenness centrality of the symbol.
    pub betweenness: f64,
    /// Commits that touched the symbol's file.
    pub commit_count: u32,
    /// Instability (Ce / (Ca + Ce)) of the symbol's module.
    pub instability: f64,
}

/// For each file under `root`, how many of the last [`CHURN_COMMITS`] commits
/// changed it, without merges.
pub fn commits_per_file(root: &Path) -> Result<HashMap<String, u32>> {
    let count = CHURN_COMMITS.to_string();
    let log = [
        "log",
        "--no-merges",
        "--max-count",
        &count,
        "--relative",
        "--name-only",
        "--format=",
        "-z",
    ];
    let names = git_read(root, &log, Duration::from_secs(30))?;
    let mut commits = HashMap::new();
    for file in names.split('\0').filter(|file| !file.is_empty()) {
        *commits.entry(file.to_string()).or_insert(0) += 1;
    }
    Ok(commits)
}

/// Compute the top-N quality hotspots by combining centrality, git churn, and instability.
///
/// Score formula: `betweenness * (1.0 + commit_count / 100.0) * (0.5 + instability)`
///
/// Higher scores indicate symbols that are both architecturally important
/// (high betweenness) AND frequently changed (high commit count) in
/// unstable modules — prime refactoring candidates.
///
/// Only functions, methods and classes of the product code count, and only
/// what the product code uses: a helper that every test calls is no hotspot.
/// `commits` is what [`commits_per_file`] found.
pub fn compute_hotspot_scores(
    symbols: &[CodeSymbol],
    relationships: &[Relationship],
    commits: &HashMap<String, u32>,
    top_n: usize,
) -> Vec<HotspotItem> {
    // 1. Centrality metrics
    let tests: HashSet<&str> = symbols
        .iter()
        .filter(|symbol| symbol.is_test())
        .map(|symbol| symbol.uid.as_str())
        .collect();
    let of_product = || {
        let is_of_test = |r: &Relationship| tests.contains(r.source_uid.as_str());
        relationships.iter().filter(move |r| !is_of_test(r))
    };
    let centrality = compute_centrality(of_product());

    // 2. Module instability (file-level)
    let coupling = compute_module_coupling(symbols, of_product(), false);
    let file_instability: HashMap<&str, f64> = coupling
        .iter()
        .map(|c| (c.module_path.as_str(), c.instability))
        .collect();

    // 3. Build scored items
    let mut items: Vec<HotspotItem> = symbols
        .iter()
        .filter(|symbol| {
            use SymbolKind::{Class, Function, Method};
            matches!(symbol.kind, Function | Method | Class) && !symbol.is_test()
        })
        .filter_map(|symbol| {
            let centrality = centrality.get(&symbol.uid)?;
            let file = symbol.file_path.as_str();
            let commit_count = commits.get(file).copied().unwrap_or(0);
            let instability = file_instability.get(file).copied().unwrap_or(0.5);
            let score = centrality.betweenness
                * (1.0 + f64::from(commit_count) / 100.0)
                * (0.5 + instability);
            (score > 0.0).then(|| HotspotItem {
                uid: symbol.uid.clone(),
                name: symbol.name.clone(),
                qualified_name: symbol.qualified_name.clone(),
                kind: symbol.kind.to_string(),
                file_path: symbol.file_path.clone(),
                score,
                degree: centrality.degree,
                betweenness: centrality.betweenness,
                commit_count,
                instability,
            })
        })
        .collect();

    // 4. Sort descending by score, truncate
    items.sort_by(|a, b| b.score.total_cmp(&a.score));
    items.truncate(top_n);
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use myceliums_storage::{RelationshipKind, SymbolMetadata};

    fn symbol(uid: &str) -> CodeSymbol {
        CodeSymbol {
            uid: uid.to_string(),
            name: uid.to_string(),
            qualified_name: uid.to_string(),
            kind: SymbolKind::Function,
            file_path: format!("src/{uid}.rs"),
            start_line: 1,
            end_line: 10,
            signature: String::new(),
            content: String::new(),
            repo_id: "test".to_string(),
            metadata: None,
        }
    }

    fn call(source: &str, target: &str) -> Relationship {
        Relationship {
            uid: format!("{source}->{target}"),
            source_uid: source.to_string(),
            target_uid: target.to_string(),
            kind: RelationshipKind::Calls,
            repo_id: "test".to_string(),
            metadata: String::new(),
        }
    }

    fn names(hotspots: &[HotspotItem]) -> Vec<&str> {
        hotspots.iter().map(|h| h.name.as_str()).collect()
    }

    #[test]
    fn what_joins_the_others_comes_first() {
        // The leaves come first in the index, and the hub and a leaf call each other.
        let symbols = ["a", "b", "c", "d", "hub"].map(symbol);
        let relationships = [
            ("hub", "a"),
            ("a", "hub"),
            ("hub", "b"),
            ("c", "hub"),
            ("c", "d"),
        ]
        .map(|(source, target)| call(source, target));
        let hotspots = compute_hotspot_scores(&symbols, &relationships, &HashMap::new(), 10);
        assert_eq!(names(&hotspots), ["hub", "c"]);
        assert!(hotspots[0].betweenness > hotspots[1].betweenness);

        let first = compute_hotspot_scores(&symbols, &relationships, &HashMap::new(), 1);
        assert_eq!(names(&first), ["hub"]);
    }

    #[test]
    fn of_two_equals_the_one_that_changes_more_comes_first() {
        let symbols = ["start", "calm", "busy", "end"].map(symbol);
        let relationships = [
            ("start", "calm"),
            ("start", "busy"),
            ("calm", "end"),
            ("busy", "end"),
        ]
        .map(|(source, target)| call(source, target));
        let commits = HashMap::from([("src/busy.rs".to_string(), 100)]);
        let hotspots = compute_hotspot_scores(&symbols, &relationships, &commits, 10);
        assert_eq!(names(&hotspots), ["busy", "start", "calm", "end"]);
        assert_eq!(hotspots[0].commit_count, 100);
        assert!((hotspots[0].score / hotspots[2].score - 2.0).abs() < 1e-9);
    }

    #[test]
    fn neither_tests_nor_what_only_they_join() {
        let mut symbols = ["test", "helper", "a", "b", "service", "store"].map(symbol);
        symbols[0].metadata = serde_json::to_string(&SymbolMetadata {
            test: true,
            ..Default::default()
        })
        .ok();
        let relationships = [
            ("test", "helper"),
            ("test", "a"),
            ("helper", "b"),
            ("a", "service"),
            ("service", "store"),
        ]
        .map(|(source, target)| call(source, target));
        let hotspots = compute_hotspot_scores(&symbols, &relationships, &HashMap::new(), 10);
        assert_eq!(names(&hotspots), ["service"]);
    }

    #[test]
    fn nothing_without_relationships() {
        let hotspots = compute_hotspot_scores(&[symbol("a")], &[], &HashMap::new(), 10);
        assert!(hotspots.is_empty());
    }

    #[test]
    fn commits_are_counted_for_each_file_below_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| git_read(dir.path(), args, Duration::from_secs(30)).unwrap();
        git(&["init", "--quiet"]);
        let commit = |files: &[&str], text: &str| {
            for file in files {
                let path = dir.path().join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            git(&["add", "--all"]);
            git(&[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--quiet",
                "--message",
                text,
            ]);
        };
        commit(&["app/größe.py", "app/b c.py", "README.md"], "one");
        commit(&["app/größe.py"], "two");

        let everywhere = commits_per_file(dir.path()).unwrap();
        assert_eq!(everywhere["app/größe.py"], 2);
        assert_eq!(everywhere["app/b c.py"], 1);
        assert_eq!(everywhere["README.md"], 1);
        assert_eq!(everywhere.len(), 3);

        let below = commits_per_file(&dir.path().join("app")).unwrap();
        assert_eq!(below["größe.py"], 2);
        assert_eq!(below.len(), 2);
    }
}
