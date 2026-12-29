//! How central the symbols are in the graph of calls, other uses, imports and
//! files.
//!
//! The graph has no directions, and two symbols are neighbours or not: neither
//! the kind nor the number of the relationships between them matters. In a real
//! repository many pairs have several, such as two functions that call each
//! other (#255).

use myceliums_storage::{CodeSymbol, Relationship, RelationshipKind};
use rayon::prelude::*;
use std::collections::HashMap;

/// From how many symbols the shortest paths are followed. In a larger graph,
/// betweenness and closeness are estimates from an even sample: following the
/// paths from every symbol of a repository with 50,000 takes minutes.
const SOURCES: usize = 512;

/// The sources one thread follows before the sums are added up. Fixed, because
/// the order of additions changes the last digits.
const SOURCES_PER_TASK: usize = 32;

/// Centrality scores for a single graph node.
#[derive(Debug, Clone)]
pub struct NodeCentrality {
    /// Symbol uid.
    pub uid: String,
    /// Share of the other nodes that are its neighbours.
    pub degree: f64,
    /// Share of the shortest paths between two other nodes that run through it.
    pub betweenness: f64,
    /// Inverse of the mean distance to the nodes it reaches, times the share of
    /// the nodes it reaches (Wasserman and Faust).
    pub closeness: f64,
    /// Eigenvector centrality: high for the neighbours of central nodes.
    pub eigenvector: f64,
}

/// The centrality of every symbol and file that calls, uses, imports or
/// contains another one, or that another one calls, uses, imports or contains.
/// It does not depend on the order of `relationships`.
pub fn compute_centrality<'a>(
    relationships: impl IntoIterator<Item = &'a Relationship>,
) -> HashMap<String, NodeCentrality> {
    Graph::new(relationships).centrality(SOURCES)
}

/// The `symbols` that have a centrality, those with the highest `score` first.
/// Equal ones are in the order of their names, then files, lines and uids: a
/// list that is read page by page has to have the same order every time.
pub fn most_central<'a>(
    symbols: &'a [CodeSymbol],
    centrality: &'a HashMap<String, NodeCentrality>,
    score: impl Fn(&NodeCentrality) -> f64,
) -> Vec<(&'a CodeSymbol, &'a NodeCentrality)> {
    let mut ranked: Vec<_> = symbols
        .iter()
        .filter_map(|symbol| Some((symbol, centrality.get(&symbol.uid)?)))
        .collect();
    let place = |s: &'a CodeSymbol| (&s.name, &s.file_path, s.start_line, &s.uid);
    ranked.sort_unstable_by(|(a, of_a), (b, of_b)| {
        let highest_first = score(of_b).total_cmp(&score(of_a));
        highest_first.then_with(|| place(a).cmp(&place(b)))
    });
    ranked
}

/// What `relationships` join, each pair once: the uids, and the links between
/// them as positions in that list. Without links of a symbol with itself.
pub(crate) fn numbered<'a>(
    relationships: impl Iterator<Item = &'a Relationship>,
) -> (Vec<&'a str>, Vec<(usize, usize)>) {
    let joined: Vec<(&str, &str)> = relationships
        .map(|r| (r.source_uid.as_str(), r.target_uid.as_str()))
        .filter(|(from, to)| from != to)
        .collect();
    let mut uids: Vec<&str> = joined.iter().flat_map(|(a, b)| [*a, *b]).collect();
    uids.sort_unstable();
    uids.dedup();
    let position: HashMap<&str, usize> = uids.iter().zip(0..).map(|(uid, i)| (*uid, i)).collect();
    let mut links: Vec<(usize, usize)> = joined
        .into_iter()
        .map(|(from, to)| (position[from], position[to]))
        .collect();
    links.sort_unstable();
    links.dedup();
    (uids, links)
}

struct Graph<'a> {
    uids: Vec<&'a str>,
    /// For each node its neighbours, each of them once.
    neighbours: Vec<Vec<usize>>,
}

impl<'a> Graph<'a> {
    fn new(relationships: impl IntoIterator<Item = &'a Relationship>) -> Self {
        use RelationshipKind::{Calls, ContainedBy, Imports, LeadsTo};
        let (uids, links) = numbered(
            relationships
                .into_iter()
                .filter(|r| matches!(r.kind, Calls | LeadsTo | Imports | ContainedBy)),
        );
        let mut neighbours = vec![Vec::new(); uids.len()];
        for (a, b) in links {
            neighbours[a].push(b);
            neighbours[b].push(a);
        }
        for list in &mut neighbours {
            list.sort_unstable();
            list.dedup();
        }
        Self { uids, neighbours }
    }

    fn centrality(&self, max_sources: usize) -> HashMap<String, NodeCentrality> {
        let count = self.uids.len();
        let sources: Vec<usize> = if count <= max_sources {
            (0..count).collect()
        } else {
            (0..max_sources).map(|i| i * count / max_sources).collect()
        };
        let paths = self.paths_from(&sources);
        let eigenvector = self.eigenvector();
        // Without neighbours or paths the sums are 0, whatever they are divided by.
        let share = |part: f64, of: usize| part / of.max(1) as f64;
        (0..count)
            .map(|node| {
                let is_source = sources.binary_search(&node).is_ok();
                let other_sources = sources.len() - usize::from(is_source);
                let reached_from = f64::from(paths.reached_from[node]);
                let centrality = NodeCentrality {
                    uid: self.uids[node].to_string(),
                    degree: share(self.neighbours[node].len() as f64, count - 1),
                    betweenness: share(
                        share(paths.through[node], other_sources),
                        count.saturating_sub(2),
                    ),
                    closeness: share(reached_from, other_sources)
                        * share(reached_from, paths.steps[node]),
                    eigenvector: eigenvector[node],
                };
                (centrality.uid.clone(), centrality)
            })
            .collect()
    }

    fn paths_from(&self, sources: &[usize]) -> Paths {
        let of_tasks: Vec<Paths> = sources
            .par_chunks(SOURCES_PER_TASK)
            .map(|sources| {
                let mut paths = Paths::none(self.uids.len());
                for source in sources {
                    self.follow_paths(*source, &mut paths);
                }
                paths
            })
            .collect();
        of_tasks
            .into_iter()
            .fold(Paths::none(self.uids.len()), Paths::and)
    }

    /// Adds the shortest paths from `source` to all nodes, with the algorithm
    /// of Brandes ("A Faster Algorithm for Betweenness Centrality", 2001).
    fn follow_paths(&self, source: usize, sums: &mut Paths) {
        const UNSEEN: usize = usize::MAX;
        let mut steps = vec![UNSEEN; self.uids.len()];
        let mut paths = vec![0.0; self.uids.len()];
        // The nodes from near to far.
        let mut reached = vec![source];
        steps[source] = 0;
        paths[source] = 1.0;
        let mut next = 0;
        while let Some(&node) = reached.get(next) {
            next += 1;
            for &neighbour in &self.neighbours[node] {
                if steps[neighbour] == UNSEEN {
                    steps[neighbour] = steps[node] + 1;
                    reached.push(neighbour);
                }
                if steps[neighbour] == steps[node] + 1 {
                    paths[neighbour] += paths[node];
                }
            }
        }

        let mut through = vec![0.0; self.uids.len()];
        for &node in reached[1..].iter().rev() {
            for &neighbour in &self.neighbours[node] {
                if steps[neighbour] + 1 == steps[node] {
                    through[neighbour] += paths[neighbour] / paths[node] * (1.0 + through[node]);
                }
            }
            sums.through[node] += through[node];
            sums.reached_from[node] += 1;
            sums.steps[node] += steps[node];
        }
    }

    /// Power iteration. A node keeps its own score besides those of its
    /// neighbours, otherwise the scores of a star alternate for ever.
    fn eigenvector(&self) -> Vec<f64> {
        const MAX_ROUNDS: usize = 100;
        const TOLERANCE: f64 = 1e-6;
        let mut scores = vec![1.0; self.uids.len()];
        for _ in 0..MAX_ROUNDS {
            let with_neighbours = |(node, neighbours): (usize, &Vec<usize>)| {
                scores[node] + neighbours.iter().map(|n| scores[*n]).sum::<f64>()
            };
            let mut next: Vec<f64> = self
                .neighbours
                .par_iter()
                .enumerate()
                .map(with_neighbours)
                .collect();
            let length = next.iter().map(|score| score * score).sum::<f64>().sqrt();
            next.iter_mut().for_each(|score| *score /= length);
            let change: f64 = next.iter().zip(&scores).map(|(a, b)| (a - b).abs()).sum();
            scores = next;
            if change < TOLERANCE * scores.len() as f64 {
                break;
            }
        }
        scores
    }
}

/// For each node, sums over the shortest paths from some sources to it and
/// through it.
struct Paths {
    /// Of the paths from a source to another node, the share through this one.
    through: Vec<f64>,
    /// How many other sources reach it.
    reached_from: Vec<u32>,
    /// The steps from all of these.
    steps: Vec<usize>,
}

impl Paths {
    fn none(nodes: usize) -> Self {
        Self {
            through: vec![0.0; nodes],
            reached_from: vec![0; nodes],
            steps: vec![0; nodes],
        }
    }

    fn and(mut self, more: Self) -> Self {
        for node in 0..self.through.len() {
            self.through[node] += more.through[node];
            self.reached_from[node] += more.reached_from[node];
            self.steps[node] += more.steps[node];
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn related(source: &str, target: &str, kind: RelationshipKind) -> Relationship {
        Relationship {
            uid: format!("{source}->{target}"),
            source_uid: source.to_string(),
            target_uid: target.to_string(),
            kind,
            repo_id: "test".to_string(),
            metadata: String::new(),
        }
    }

    fn calls(pairs: &[(&str, &str)]) -> Vec<Relationship> {
        pairs
            .iter()
            .map(|(source, target)| related(source, target, RelationshipKind::Calls))
            .collect()
    }

    fn close(value: f64, expected: f64) {
        assert!(
            (value - expected).abs() < 1e-6,
            "{value}, expected {expected}"
        );
    }

    #[test]
    fn every_path_through_a_star_passes_its_hub() {
        let star = calls(&[("hub", "a"), ("hub", "b"), ("hub", "c"), ("d", "hub")]);
        let centrality = compute_centrality(&star);
        assert_eq!(centrality.len(), 5);
        let (hub, leaf) = (&centrality["hub"], &centrality["a"]);
        close(hub.degree, 1.0);
        close(hub.betweenness, 1.0);
        close(hub.closeness, 1.0);
        close(leaf.degree, 0.25);
        close(leaf.betweenness, 0.0);
        // One step to the hub, two to each of the three other leaves.
        close(leaf.closeness, 4.0 / 7.0);
        // The hub is worth as much as all four leaves: 1/√2 and 1/√8.
        assert!((hub.eigenvector - 0.5f64.sqrt()).abs() < 1e-4);
        assert!((leaf.eigenvector - 0.125f64.sqrt()).abs() < 1e-4);
    }

    #[test]
    fn a_path_is_shared_by_equal_ways() {
        // a - b - d and a - c - d.
        let square = calls(&[("a", "b"), ("a", "c"), ("b", "d"), ("c", "d")]);
        for centrality in compute_centrality(&square).values() {
            close(centrality.betweenness, 0.5 / 3.0);
        }
    }

    #[test]
    fn several_relationships_count_like_one() {
        let once = calls(&[("a", "b"), ("b", "c")]);
        let mut often = calls(&[("a", "b"), ("b", "a"), ("a", "b"), ("b", "c"), ("c", "c")]);
        often.push(related("c", "b", RelationshipKind::Imports));
        let (once, often) = (compute_centrality(&once), compute_centrality(&often));
        assert_eq!(often.len(), 3);
        close(often["b"].betweenness, 1.0);
        for (uid, expected) in once {
            close(often[&uid].degree, expected.degree);
            close(often[&uid].betweenness, expected.betweenness);
            close(often[&uid].closeness, expected.closeness);
            close(often[&uid].eigenvector, expected.eigenvector);
        }
    }

    #[test]
    fn imports_and_files_join_symbols_too() {
        let relationships = [
            related("a", "b", RelationshipKind::Calls),
            related("b", "c", RelationshipKind::Imports),
            related("c", "file", RelationshipKind::ContainedBy),
            related("file", "x", RelationshipKind::References),
        ];
        let centrality = compute_centrality(&relationships);
        assert_eq!(centrality.len(), 4);
        close(centrality["b"].betweenness, 2.0 / 3.0);
        close(centrality["c"].betweenness, 2.0 / 3.0);
    }

    /// #273: a component that is only rendered had no neighbour but its file.
    #[test]
    fn what_uses_a_symbol_without_a_call_is_its_neighbour() {
        let used = [
            related("page", "layout", RelationshipKind::LeadsTo),
            related("layout", "format", RelationshipKind::Calls),
        ];
        close(compute_centrality(&used)["layout"].betweenness, 1.0);
    }

    /// #273: equal scores came in the order of a hash map, another one with
    /// every call, so that pages repeated some symbols and left others out.
    #[test]
    fn equal_symbols_have_one_order() {
        let symbol = |uid: &str, name: &str, file: &str, line| CodeSymbol {
            uid: uid.to_string(),
            name: name.to_string(),
            qualified_name: name.to_string(),
            kind: myceliums_storage::SymbolKind::Function,
            file_path: file.to_string(),
            start_line: line,
            end_line: line,
            signature: String::new(),
            content: String::new(),
            repo_id: "test".to_string(),
            metadata: None,
        };
        let symbols = [
            symbol("6", "load", "b.py", 9),
            symbol("5", "load", "b.py", 9),
            symbol("7", "load", "b.py", 3),
            symbol("8", "load", "a.py", 9),
            symbol("9", "hub", "z.py", 1),
            symbol("4", "alone", "a.py", 1),
            symbol("3", "init", "z.py", 1),
        ];
        let star = calls(&[("9", "3"), ("9", "5"), ("9", "6"), ("9", "7"), ("9", "8")]);
        let centrality = compute_centrality(&star);
        let ranked = most_central(&symbols, &centrality, |of| of.degree);
        let uids: Vec<&str> = ranked.iter().map(|(s, _)| s.uid.as_str()).collect();
        assert_eq!(uids, ["9", "3", "8", "7", "5", "6"]);
    }

    #[test]
    fn the_scores_do_not_depend_on_the_order_of_the_relationships() {
        let name = |i: usize| format!("{:03}", i % 700);
        let mut relationships: Vec<Relationship> = (0..2100)
            .map(|i| related(&name(i), &name(i * i + 7), RelationshipKind::Calls))
            .collect();
        let scores = |relationships: &[Relationship]| {
            let mut scores: Vec<_> = compute_centrality(relationships)
                .into_values()
                .map(|c| (c.uid, [c.degree, c.betweenness, c.closeness, c.eigenvector]))
                .collect();
            scores.sort_by(|a, b| a.0.cmp(&b.0));
            scores
        };
        let expected = scores(&relationships);
        relationships.reverse();
        relationships.rotate_left(1000);
        assert_eq!(scores(&relationships), expected);
    }

    #[test]
    fn separate_parts_are_less_close() {
        let centrality = compute_centrality(&calls(&[("a", "b"), ("c", "d")]));
        assert_eq!(centrality.len(), 4);
        // It reaches one of three others, in one step.
        close(centrality["a"].closeness, 1.0 / 3.0);
        close(centrality["a"].betweenness, 0.0);
    }

    #[test]
    fn nothing_to_follow() {
        assert!(compute_centrality(&[]).is_empty());
        assert!(compute_centrality(&calls(&[("a", "a")])).is_empty());
    }

    /// Twenty modules of a hundred functions. Each function calls the entry of
    /// its module and a neighbour, and the entries call each other in a ring.
    #[test]
    fn a_sample_finds_the_same_bridges() {
        let name = |module: usize, function: usize| format!("{module:02}-{function:03}");
        let mut relationships = Vec::new();
        for module in 0..20 {
            let entry = name(module, 0);
            relationships.push(related(
                &entry,
                &name((module + 1) % 20, 0),
                RelationshipKind::Calls,
            ));
            for function in 1..100 {
                let caller = name(module, function);
                relationships.push(related(&caller, &entry, RelationshipKind::Calls));
                let neighbour = name(module, function % 99 + 1);
                relationships.push(related(&caller, &neighbour, RelationshipKind::Calls));
            }
        }
        let graph = Graph::new(&relationships);
        let (exact, sampled) = (graph.centrality(usize::MAX), graph.centrality(SOURCES));
        assert_eq!(exact.len(), 2000);
        for module in 0..20 {
            let entry = name(module, 0);
            let (exact, sampled) = (&exact[&entry], &sampled[&entry]);
            assert!(exact.betweenness > 0.2, "{exact:?}");
            assert!((sampled.betweenness / exact.betweenness - 1.0).abs() < 0.05);
            assert!((sampled.closeness / exact.closeness - 1.0).abs() < 0.05);
        }
        let most_of_the_rest = sampled
            .iter()
            .filter(|(uid, _)| !uid.ends_with("-000"))
            .map(|(_, centrality)| centrality.betweenness)
            .fold(0.0, f64::max);
        assert!(most_of_the_rest < 0.01, "{most_of_the_rest}");
    }
}
