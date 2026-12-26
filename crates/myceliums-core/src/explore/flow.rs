//! How the symbols of an answer work together: which of them call which, as
//! one tree, and what connects those the question names.

use std::collections::VecDeque;

use rustc_hash::{FxHashMap, FxHashSet};

use super::call_graph::{CallGraph, Link, Node};

/// Longest chain of calls looked for between two named symbols.
const MAX_CHAIN: usize = 7;
/// Most symbols added to connect the named ones.
const MAX_CONNECTING: usize = 8;
/// A less certain call is a guess; a chain of guesses says nothing.
const CHAIN_CERTAINTY: f64 = 0.5;
/// Deepest line of the tree.
const MAX_DEPTH: usize = 8;

/// The symbols on the shortest chains of calls between those in `named`.
pub(super) fn connecting(graph: &CallGraph, named: &[Node]) -> Vec<Node> {
    let mut chains: Vec<Vec<Node>> = named
        .iter()
        .flat_map(|&from| chains_from(graph, from, named))
        .collect();
    chains.sort_by_key(Vec::len);
    let mut between: Vec<Node> = Vec::new();
    for chain in chains {
        let missing = chain.iter().filter(|node| !between.contains(node)).count();
        if between.len() + missing > MAX_CONNECTING {
            break;
        }
        for node in chain {
            if !between.contains(&node) {
                between.push(node);
            }
        }
    }
    between
}

/// For each other symbol in `named` that `from` reaches: what lies between
/// them on the shortest chain, in call order.
fn chains_from(graph: &CallGraph, from: Node, named: &[Node]) -> Vec<Vec<Node>> {
    let mut missing: FxHashSet<Node> = named.iter().copied().filter(|&n| n != from).collect();
    let mut caller: FxHashMap<Node, Node> = FxHashMap::default();
    let mut queue = VecDeque::from([(from, 0)]);
    let mut chains = Vec::new();
    while let Some((node, calls)) = queue.pop_front() {
        if missing.remove(&node) {
            let mut chain = Vec::new();
            let mut at = node;
            while let Some(&before) = caller.get(&at) {
                if before == from {
                    break;
                }
                chain.push(before);
                at = before;
            }
            chain.reverse();
            chains.push(chain);
        }
        if missing.is_empty() {
            break;
        }
        if calls == MAX_CHAIN {
            continue;
        }
        for link in graph.callees(node) {
            let new = link.to != from && !caller.contains_key(&link.to);
            if new && link.certainty >= CHAIN_CERTAINTY {
                caller.insert(link.to, node);
                queue.push_back((link.to, calls + 1));
            }
        }
    }
    chains
}

/// One line of the call tree.
#[derive(Debug, Clone, Copy)]
pub(super) struct Step<'a> {
    pub(super) node: Node,
    /// Calls between the root of its tree and this symbol.
    pub(super) depth: usize,
    /// The call that leads here; `None` for a root.
    pub(super) call: Option<Call<'a>>,
    /// Its own calls are listed where it first appears.
    pub(super) repeated: bool,
}

/// A call in the tree.
#[derive(Debug, Clone, Copy)]
pub(super) struct Call<'a> {
    pub(super) from: Node,
    pub(super) link: Link<'a>,
}

/// The calls between `nodes` (most relevant first) as a tree in reading
/// order: callers before callees, callees in the order of the calls. Symbols
/// without a call to or from another of them are left out.
pub(super) fn call_tree<'a>(graph: &CallGraph<'a>, nodes: &[Node]) -> Vec<Step<'a>> {
    let among: FxHashSet<Node> = nodes.iter().copied().collect();
    let calls: FxHashMap<Node, Vec<Link<'a>>> = nodes
        .iter()
        .map(|&node| {
            let mut calls: Vec<Link> = graph
                .callees(node)
                .iter()
                .filter(|link| among.contains(&link.to))
                .copied()
                .collect();
            calls.sort_by_key(|link| (link.line, link.to));
            (node, calls)
        })
        .collect();
    let called: FxHashSet<Node> = calls.values().flatten().map(|link| link.to).collect();
    // Symbols that only call each other in a circle have no root; the most
    // relevant of them serves as one.
    let roots = nodes.iter().filter(|node| !called.contains(node));
    let mut tree = Tree {
        calls: &calls,
        seen: FxHashSet::default(),
        steps: Vec::new(),
    };
    for &root in roots.chain(nodes) {
        if !tree.seen.contains(&root) && !calls[&root].is_empty() {
            tree.visit(root, 0, None);
        }
    }
    tree.steps
}

struct Tree<'t, 'a> {
    calls: &'t FxHashMap<Node, Vec<Link<'a>>>,
    seen: FxHashSet<Node>,
    steps: Vec<Step<'a>>,
}

impl<'a> Tree<'_, 'a> {
    fn visit(&mut self, node: Node, depth: usize, call: Option<Call<'a>>) {
        let repeated = !self.seen.insert(node);
        let calls = &self.calls[&node];
        self.steps.push(Step {
            node,
            depth,
            call,
            repeated: repeated && !calls.is_empty(),
        });
        if repeated || depth == MAX_DEPTH {
            return;
        }
        for &link in calls {
            self.visit(link.to, depth + 1, Some(Call { from: node, link }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explore::test_index::{call, symbol};
    use myceliums_storage::{CodeSymbol, Relationship};

    /// Symbols `0..n` and calls between them, all `exact` unless `label` says
    /// otherwise.
    fn index(
        n: usize,
        calls: &[(usize, usize)],
        label: &str,
    ) -> (Vec<CodeSymbol>, Vec<Relationship>) {
        let symbols: Vec<CodeSymbol> = (0..n)
            .map(|i| symbol(&format!("f{i}"), "a.ts", ""))
            .collect();
        let calls = calls
            .iter()
            .enumerate()
            .map(|(line, &(from, to))| call(&symbols[from], &symbols[to], line as u32 + 1, label))
            .collect();
        (symbols, calls)
    }

    /// `depth:node`, with `*` for a repeated one.
    fn tree(graph: &CallGraph, nodes: &[Node]) -> Vec<String> {
        call_tree(graph, nodes)
            .iter()
            .map(|s| {
                format!(
                    "{}:{}{}",
                    s.depth,
                    s.node,
                    if s.repeated { "*" } else { "" }
                )
            })
            .collect()
    }

    #[test]
    fn what_lies_on_the_shortest_chain_connects_two_symbols() {
        // 0 → 1 → 2 → 5 and the detour 0 → 3 → 4 → 2.
        let (symbols, calls) = index(
            6,
            &[(0, 1), (1, 2), (2, 5), (0, 3), (3, 4), (4, 2)],
            "exact",
        );
        let graph = CallGraph::new(&symbols, &calls);
        assert_eq!(connecting(&graph, &[5, 0]), [1, 2]);
        assert!(
            connecting(&graph, &[0, 1]).is_empty(),
            "they call each other directly"
        );
        assert!(connecting(&graph, &[0]).is_empty());
    }

    #[test]
    fn a_guess_or_a_very_long_chain_connects_nothing() {
        let (symbols, calls) = index(3, &[(0, 1), (1, 2)], "ambiguous");
        let graph = CallGraph::new(&symbols, &calls);
        assert!(connecting(&graph, &[0, 2]).is_empty());

        let chain: Vec<(usize, usize)> = (0..9).map(|i| (i, i + 1)).collect();
        let (symbols, calls) = index(10, &chain, "exact");
        let graph = CallGraph::new(&symbols, &calls);
        assert_eq!(connecting(&graph, &[0, 7]).len(), 6);
        assert!(connecting(&graph, &[0, 8]).is_empty());
    }

    #[test]
    fn the_tree_reads_in_the_order_of_the_calls() {
        // 0 calls 2, then 1; 1 calls 2; 3 is not called and calls nothing.
        let (symbols, calls) = index(5, &[(0, 2), (0, 1), (1, 2), (2, 4)], "exact");
        let graph = CallGraph::new(&symbols, &calls);
        assert_eq!(tree(&graph, &[1, 2, 0, 3]), ["0:0", "1:2", "1:1", "2:2"]);
        // With its callee in the answer, a repeated symbol points back.
        assert_eq!(
            tree(&graph, &[1, 2, 0, 3, 4]),
            ["0:0", "1:2", "2:4", "1:1", "2:2*"]
        );
        assert!(tree(&graph, &[0, 3]).is_empty());
    }

    #[test]
    fn a_circle_starts_at_its_most_relevant_symbol() {
        let (symbols, calls) = index(3, &[(0, 1), (1, 2), (2, 0)], "exact");
        let graph = CallGraph::new(&symbols, &calls);
        assert_eq!(tree(&graph, &[1, 0, 2]), ["0:1", "1:2", "2:0", "3:1*"]);
    }
}
