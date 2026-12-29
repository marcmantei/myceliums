//! Circular dependencies: groups of symbols that all reach each other through
//! calls and imports.

use crate::centrality::numbered;
use myceliums_storage::{CodeSymbol, Relationship, RelationshipKind};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::mem::replace;

/// Symbols that all reach each other.
#[derive(Debug, Clone)]
pub struct DependencyCycle {
    /// Symbol UIDs in this cycle
    pub member_uids: Vec<String>,
    /// Human-readable names
    pub member_names: Vec<String>,
    /// Number of symbols in the cycle
    pub size: usize,
    /// Files involved
    pub files: Vec<String>,
    /// The names along a short way round: each symbol calls or imports the next
    /// one, and the last one the first.
    pub round: Vec<String>,
}

/// Detect circular dependencies through CALLS and/or IMPORTS edges.
///
/// The largest first. The members of each are in the order of files and lines.
pub fn detect_cycles(
    symbols: &[CodeSymbol],
    relationships: &[Relationship],
    include_calls: bool,
    include_imports: bool,
    min_cycle_size: usize,
) -> Vec<DependencyCycle> {
    let (uids, links) = numbered(relationships.iter().filter(|r| {
        (include_calls && r.kind == RelationshipKind::Calls)
            || (include_imports && r.kind == RelationshipKind::Imports)
    }));
    let mut successors = vec![Vec::new(); uids.len()];
    for (from, to) in links {
        successors[from].push(to);
    }
    let by_uid: HashMap<&str, &CodeSymbol> = symbols.iter().map(|s| (s.uid.as_str(), s)).collect();
    let symbol = |node: &usize| by_uid.get(uids[*node]).copied();
    let names = |nodes: &[usize]| -> Vec<String> {
        nodes
            .iter()
            .filter_map(symbol)
            .map(|s| s.name.clone())
            .collect()
    };

    let mut cycles: Vec<DependencyCycle> = strong_components(&successors)
        .into_iter()
        .filter(|members| members.len() >= min_cycle_size.max(2))
        .map(|mut members| {
            members.sort_by_key(|node| symbol(node).map(|s| (&s.file_path, s.start_line)));
            let mut files: Vec<String> = members
                .iter()
                .filter_map(symbol)
                .map(|s| s.file_path.clone())
                .collect();
            files.dedup();
            DependencyCycle {
                member_uids: members.iter().map(|node| uids[*node].to_string()).collect(),
                member_names: names(&members),
                size: members.len(),
                files,
                round: names(&short_round(&members, &successors)),
            }
        })
        .collect();
    cycles.sort_by_key(|cycle| Reverse(cycle.size));
    cycles
}

/// The groups of nodes that all reach each other, in linear time (Kosaraju's
/// algorithm). A node that reaches none that reaches it is a group of its own.
fn strong_components(successors: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut seen = vec![false; successors.len()];
    // A node comes after everything it reaches, unless that reaches it too.
    let mut finished = Vec::with_capacity(successors.len());
    for start in 0..successors.len() {
        if replace(&mut seen[start], true) {
            continue;
        }
        let mut path = vec![(start, successors[start].iter())];
        while let Some((node, ahead)) = path.last_mut() {
            match ahead.next() {
                Some(&next) if !replace(&mut seen[next], true) => {
                    path.push((next, successors[next].iter()));
                }
                Some(_) => {}
                None => {
                    finished.push(*node);
                    path.pop();
                }
            }
        }
    }

    let mut predecessors = vec![Vec::new(); successors.len()];
    for (node, ahead) in successors.iter().enumerate() {
        for &next in ahead {
            predecessors[next].push(node);
        }
    }
    let mut grouped = vec![false; successors.len()];
    let mut components = Vec::new();
    for start in finished.into_iter().rev() {
        if replace(&mut grouped[start], true) {
            continue;
        }
        let mut members = vec![start];
        let mut next = 0;
        while let Some(&node) = members.get(next) {
            next += 1;
            for &before in &predecessors[node] {
                if !replace(&mut grouped[before], true) {
                    members.push(before);
                }
            }
        }
        components.push(members);
    }
    components
}

/// The nodes along a shortest way round within `members`, which all reach each
/// other. In a large group, the shortest through one of the first hundred.
fn short_round(members: &[usize], successors: &[Vec<usize>]) -> Vec<usize> {
    let inside: HashSet<usize> = members.iter().copied().collect();
    let mut shortest: Vec<usize> = Vec::new();
    for &start in members.iter().take(100) {
        // The node before each one on the shortest way from `start`.
        let mut before: HashMap<usize, usize> = HashMap::new();
        let mut ahead = VecDeque::from([start]);
        while let Some(node) = ahead.pop_front() {
            for &next in successors[node].iter().filter(|next| inside.contains(next)) {
                before.entry(next).or_insert_with(|| {
                    ahead.push_back(next);
                    node
                });
            }
            if before.contains_key(&start) {
                break;
            }
        }
        let mut round = Vec::new();
        let mut node = before[&start];
        while node != start {
            round.push(node);
            node = before[&node];
        }
        round.push(start);
        round.reverse();
        if shortest.is_empty() || round.len() < shortest.len() {
            shortest = round;
        }
        if shortest.len() == 2 {
            break;
        }
    }
    shortest
}

#[cfg(test)]
mod tests {
    use super::*;
    use myceliums_storage::SymbolKind;

    fn make_symbol(uid: &str, name: &str) -> CodeSymbol {
        CodeSymbol {
            uid: uid.to_string(),
            name: name.to_string(),
            qualified_name: name.to_string(),
            kind: SymbolKind::Function,
            file_path: "src/lib.rs".to_string(),
            start_line: 1,
            end_line: 10,
            signature: String::new(),
            content: String::new(),
            repo_id: "test".to_string(),
            metadata: None,
        }
    }

    fn make_call(source: &str, target: &str) -> Relationship {
        Relationship {
            uid: format!("{}->{}", source, target),
            source_uid: source.to_string(),
            target_uid: target.to_string(),
            kind: RelationshipKind::Calls,
            repo_id: "test".to_string(),
            metadata: String::new(),
        }
    }

    #[test]
    fn test_simple_cycle() {
        let symbols = vec![
            make_symbol("a", "alpha"),
            make_symbol("b", "beta"),
            make_symbol("c", "gamma"),
        ];
        // a -> b -> c -> a (cycle of 3)
        let rels = vec![
            make_call("a", "b"),
            make_call("b", "c"),
            make_call("c", "a"),
        ];

        let cycles = detect_cycles(&symbols, &rels, true, false, 2);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].size, 3);
    }

    #[test]
    fn test_no_cycle() {
        let symbols = vec![
            make_symbol("a", "alpha"),
            make_symbol("b", "beta"),
            make_symbol("c", "gamma"),
        ];
        // a -> b -> c (no cycle)
        let rels = vec![make_call("a", "b"), make_call("b", "c")];

        let cycles = detect_cycles(&symbols, &rels, true, false, 2);
        assert!(cycles.is_empty());
    }

    #[test]
    fn test_multiple_cycles() {
        let symbols = vec![
            make_symbol("a", "alpha"),
            make_symbol("b", "beta"),
            make_symbol("c", "gamma"),
            make_symbol("d", "delta"),
        ];
        // Cycle 1: a <-> b
        // Cycle 2: c <-> d
        let rels = vec![
            make_call("a", "b"),
            make_call("b", "a"),
            make_call("c", "d"),
            make_call("d", "c"),
        ];

        let cycles = detect_cycles(&symbols, &rels, true, false, 2);
        assert_eq!(cycles.len(), 2);
    }

    #[test]
    fn test_min_cycle_size_filter() {
        let symbols = vec![make_symbol("a", "alpha"), make_symbol("b", "beta")];
        // a <-> b (cycle of 2)
        let rels = vec![make_call("a", "b"), make_call("b", "a")];

        // min_cycle_size = 3 should filter this out
        let cycles = detect_cycles(&symbols, &rels, true, false, 3);
        assert!(cycles.is_empty());

        // min_cycle_size = 2 should include it
        let cycles = detect_cycles(&symbols, &rels, true, false, 2);
        assert_eq!(cycles.len(), 1);
    }

    #[test]
    fn test_empty_graph() {
        let cycles = detect_cycles(&[], &[], true, true, 2);
        assert!(cycles.is_empty());
    }

    fn make_import(source: &str, target: &str) -> Relationship {
        Relationship {
            uid: format!("{}->{}", source, target),
            source_uid: source.to_string(),
            target_uid: target.to_string(),
            kind: RelationshipKind::Imports,
            repo_id: "test".to_string(),
            metadata: String::new(),
        }
    }

    #[test]
    fn test_cycle_with_imports_only() {
        let symbols = vec![make_symbol("a", "alpha"), make_symbol("b", "beta")];
        let rels = vec![make_import("a", "b"), make_import("b", "a")];

        // include_calls=false, include_imports=true
        let cycles = detect_cycles(&symbols, &rels, false, true, 2);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].size, 2);
    }

    #[test]
    fn test_cycle_mixed_calls_and_imports() {
        let symbols = vec![
            make_symbol("a", "alpha"),
            make_symbol("b", "beta"),
            make_symbol("c", "gamma"),
        ];
        // a calls b, b imports c, c calls a → cycle
        let rels = vec![
            make_call("a", "b"),
            make_import("b", "c"),
            make_call("c", "a"),
        ];

        let cycles = detect_cycles(&symbols, &rels, true, true, 2);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].size, 3);
    }

    #[test]
    fn test_calls_only_flag_ignores_imports() {
        let symbols = vec![make_symbol("a", "alpha"), make_symbol("b", "beta")];
        // Import cycle only
        let rels = vec![make_import("a", "b"), make_import("b", "a")];

        // include_calls=true, include_imports=false → should find no cycles
        let cycles = detect_cycles(&symbols, &rels, true, false, 2);
        assert!(cycles.is_empty());
    }

    fn on_lines_1_to_4() -> Vec<CodeSymbol> {
        let on_line = |(uid, start_line)| CodeSymbol {
            start_line,
            ..make_symbol(uid, uid)
        };
        ["a", "b", "c", "d"]
            .into_iter()
            .zip(1..)
            .map(on_line)
            .collect()
    }

    #[test]
    fn the_round_follows_the_calls() {
        // In the order of the lines: a, b, c, d. They call each other otherwise.
        let symbols = on_lines_1_to_4();
        let rels = [("a", "c"), ("c", "b"), ("b", "d"), ("d", "a"), ("d", "c")]
            .map(|(source, target)| make_call(source, target));
        let cycles = detect_cycles(&symbols, &rels, true, false, 2);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].member_names, ["a", "b", "c", "d"]);
        // The way through a has four steps.
        assert_eq!(cycles[0].round, ["b", "d", "c"]);
    }

    #[test]
    fn what_a_cycle_only_reaches_is_not_in_it() {
        let symbols = on_lines_1_to_4();
        let rels = [("a", "b"), ("b", "c"), ("c", "b"), ("c", "d"), ("d", "d")]
            .map(|(source, target)| make_call(source, target));
        let cycles = detect_cycles(&symbols, &rels, true, false, 2);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].member_names, ["b", "c"]);
    }

    /// Every call graph has many groups of one. The time grew with the square
    /// of their number (#255).
    #[test]
    fn test_large_cycle() {
        let n = 20_000;
        let symbols: Vec<CodeSymbol> = (0..n)
            .map(|i| make_symbol(&format!("s{}", i), &format!("sym_{}", i)))
            .collect();
        // Chain: s0->s1->s2->...->s9->s0
        let mut rels: Vec<Relationship> = (0..n - 1)
            .map(|i| make_call(&format!("s{}", i), &format!("s{}", i + 1)))
            .collect();
        rels.push(make_call(&format!("s{}", n - 1), "s0"));

        let cycles = detect_cycles(&symbols, &rels, true, false, 2);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].size, n);
    }

    #[test]
    fn test_cycle_files_deduplication() {
        // Two symbols in same file form a cycle
        let symbols = vec![
            CodeSymbol {
                uid: "a".to_string(),
                name: "alpha".to_string(),
                qualified_name: "alpha".to_string(),
                kind: SymbolKind::Function,
                file_path: "src/shared.rs".to_string(),
                start_line: 1,
                end_line: 10,
                signature: String::new(),
                content: String::new(),
                repo_id: "test".to_string(),
                metadata: None,
            },
            CodeSymbol {
                uid: "b".to_string(),
                name: "beta".to_string(),
                qualified_name: "beta".to_string(),
                kind: SymbolKind::Function,
                file_path: "src/shared.rs".to_string(),
                start_line: 11,
                end_line: 20,
                signature: String::new(),
                content: String::new(),
                repo_id: "test".to_string(),
                metadata: None,
            },
        ];
        let rels = vec![make_call("a", "b"), make_call("b", "a")];

        let cycles = detect_cycles(&symbols, &rels, true, false, 2);
        assert_eq!(cycles.len(), 1);
        // Files list should be deduplicated — only one "src/shared.rs"
        assert_eq!(
            cycles[0].files.len(),
            1,
            "Files should be deduplicated: {:?}",
            cycles[0].files
        );
    }
}
