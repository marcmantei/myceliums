//! Circular dependencies: groups of symbols that all reach each other through
//! calls and imports.

use crate::centrality::numbered;
use crate::navigation::located_name;
use crate::resolver::is_ambiguous_call;
use myceliums_storage::{CodeSymbol, Relationship, RelationshipKind};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::mem::replace;

/// The most names an answer gives of one cycle. Those of thousands would fill
/// an agent's context and say no more.
const MAX_NAMES: usize = 20;

/// Symbols that all reach each other.
#[derive(Debug, Clone)]
pub struct DependencyCycle {
    /// Symbol UIDs in this cycle
    pub member_uids: Vec<String>,
    /// Names that tell the members apart: their qualified names, with the file
    /// where several share one, and with the line where a file has several.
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
/// Without the calls that several symbols qualify for ([`is_ambiguous_call`]):
/// where a method calls the one of its name on another object, the edges to
/// both would make a cycle of methods that never call each other.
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
        (include_calls && r.kind == RelationshipKind::Calls && !is_ambiguous_call(r))
            || (include_imports && r.kind == RelationshipKind::Imports)
    }));
    let mut successors = vec![Vec::new(); uids.len()];
    for (from, to) in links {
        successors[from].push(to);
    }
    let by_uid: HashMap<&str, &CodeSymbol> = symbols.iter().map(|s| (s.uid.as_str(), s)).collect();
    let symbol = |node: &usize| by_uid.get(uids[*node]).copied();

    let mut cycles: Vec<DependencyCycle> = strong_components(&successors)
        .into_iter()
        .filter(|members| members.len() >= min_cycle_size.max(2))
        .map(|mut members| {
            members.sort_by_key(|node| symbol(node).map(|s| (&s.file_path, s.start_line)));
            let known: Vec<&CodeSymbol> = members.iter().filter_map(symbol).collect();
            let mut files: Vec<String> = known.iter().map(|s| s.file_path.clone()).collect();
            files.dedup();
            let member_names = distinct_names(&known);
            let name_of: HashMap<&str, &String> = known
                .iter()
                .zip(&member_names)
                .map(|(symbol, name)| (symbol.uid.as_str(), name))
                .collect();
            let round = short_round(&members, &successors)
                .iter()
                .filter_map(|node| name_of.get(uids[*node]).map(|name| name.to_string()))
                .collect();
            DependencyCycle {
                member_uids: members.iter().map(|node| uids[*node].to_string()).collect(),
                member_names,
                size: members.len(),
                files,
                round,
            }
        })
        .collect();
    cycles.sort_by_key(|cycle| Reverse(cycle.size));
    cycles
}

/// A name for each of `members` that no other one has. It says no more than it
/// must: the qualified name, or else [`located_name`], or else that with the
/// line. In linear time, for cycles of thousands.
fn distinct_names(members: &[&CodeSymbol]) -> Vec<String> {
    let mut with_name: HashMap<&str, usize> = HashMap::new();
    let mut in_file: HashMap<(&str, &str), usize> = HashMap::new();
    for member in members {
        let name = member.qualified_name.as_str();
        *with_name.entry(name).or_default() += 1;
        *in_file.entry((name, &member.file_path)).or_default() += 1;
    }
    members
        .iter()
        .map(|member| {
            let name = member.qualified_name.as_str();
            if with_name[name] == 1 {
                name.to_string()
            } else if in_file[&(name, member.file_path.as_str())] == 1 {
                located_name(*member)
            } else {
                format!("{}:{}", located_name(*member), member.start_line)
            }
        })
        .collect()
}

/// The first twenty of the `names` of a cycle, and how many more there are.
pub fn first_names(names: &[String], separator: &str) -> String {
    let first = names[..names.len().min(MAX_NAMES)].join(separator);
    match names.len().saturating_sub(MAX_NAMES) {
        0 => first,
        more => format!("{first} (+{more} more)"),
    }
}

/// `a → b → a`: the way along the [`DependencyCycle::round`] and back to its
/// start. A long one is cut like any list of names.
pub fn way_round(round: &[String], arrow: &str) -> String {
    let start = round.first().map_or("", String::as_str);
    format!("{}{arrow}{start}", first_names(round, arrow))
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

    /// #273: a method that calls the one of its name on another object has an
    /// edge to each namesake, and `fetch -> fetch -> fetch` was a cycle.
    #[test]
    fn a_call_with_several_candidates_closes_no_cycle() {
        let symbols = ["a", "b"].map(|uid| make_symbol(uid, "fetch"));
        let calls = |resolution: &str| {
            [("a", "b"), ("b", "a")].map(|(source, target)| Relationship {
                metadata: format!("line:1;resolved:{resolution}"),
                ..make_call(source, target)
            })
        };
        let found = |resolution| detect_cycles(&symbols, &calls(resolution), true, true, 2).len();
        assert_eq!(found("ambiguous"), 0);
        assert_eq!(found("name-match"), 1);
    }

    #[test]
    fn the_names_tell_the_members_apart() {
        let member = |uid: &str, qualified_name: &str, file: &str, start_line| CodeSymbol {
            qualified_name: qualified_name.to_string(),
            file_path: file.to_string(),
            start_line,
            ..make_symbol(uid, "fetch")
        };
        let symbols = [
            member("1", "Store.fetch", "a.py", 1),
            member("2", "Cache.fetch", "b.py", 1),
            member("3", "Cache.fetch", "c.py", 1),
            member("4", "Cache.fetch", "c.py", 9),
        ];
        let rels = [("1", "2"), ("2", "3"), ("3", "4"), ("4", "1")]
            .map(|(source, target)| make_call(source, target));
        let cycles = detect_cycles(&symbols, &rels, true, false, 2);
        let names = [
            "Store.fetch",
            "b.py:Cache.fetch",
            "c.py:Cache.fetch:1",
            "c.py:Cache.fetch:9",
        ];
        assert_eq!(cycles[0].member_names, names);
        assert_eq!(cycles[0].round, names);
    }

    #[test]
    fn twenty_names_of_a_cycle_are_enough() {
        let names: Vec<String> = (1..=21).map(|i| i.to_string()).collect();
        assert_eq!(first_names(&names[..3], ", "), "1, 2, 3");
        assert!(first_names(&names[..20], ", ").ends_with(", 19, 20"));
        assert!(first_names(&names, ", ").ends_with(", 19, 20 (+1 more)"));
        assert_eq!(way_round(&names[..2], " → "), "1 → 2 → 1");
        assert!(way_round(&names, " → ").ends_with(" → 20 (+1 more) → 1"));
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
