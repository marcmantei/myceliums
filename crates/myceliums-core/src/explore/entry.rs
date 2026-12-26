//! What the searches find for a question: where the relevance starts, next to
//! what the symbols say about themselves ([`super::description`]).

use myceliums_storage::CodeSymbol;
use rustc_hash::FxHashMap;

use super::call_graph::{CallGraph, Node};
use super::question::Question;
use crate::search::KeywordRanking;

/// How well the keyword search and, with embeddings, the vector search found
/// each symbol: 1 for the best hit of one of them, 2 for the best of both.
pub(super) fn found(
    graph: &CallGraph,
    question: &Question,
    nearest: &[(CodeSymbol, f64)],
) -> FxHashMap<Node, f64> {
    let keywords = KeywordRanking::new(graph.symbols, &question.search_text);
    let hits = keywords.matches();
    let best = hits.first().map_or(1.0, |hit| hit.score);
    let mut found: FxHashMap<Node, f64> = hits
        .iter()
        .filter_map(|hit| Some((graph.position(&hit.symbol.uid)?, hit.score / best)))
        .collect();
    // Similarities differ little between the first hit and the last; what
    // tells the hits apart is where they lie between the two.
    let similarity = |hit: Option<&(CodeSymbol, f64)>| hit.map_or(0.0, |(_, s)| *s);
    let last = similarity(nearest.last());
    let range = similarity(nearest.first()) - last;
    for (symbol, similarity) in nearest {
        if let Some(node) = graph.position(&symbol.uid) {
            let share = if range > 0.0 {
                (similarity - last) / range
            } else {
                1.0
            };
            *found.entry(node).or_default() += share;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explore::test_index::symbol;

    #[test]
    fn both_searches_add_up() {
        let symbols = [
            symbol("expireSession", "a.ts", ""),
            symbol("dropStale", "b.ts", ""),
            symbol("other", "c.ts", ""),
        ];
        let graph = CallGraph::new(&symbols, &[]);
        let question = Question::new("how does a session expire");
        assert_eq!(
            found(&graph, &question, &[]),
            FxHashMap::from_iter([(0, 1.0)])
        );
        let near = |i: usize, similarity| (symbols[i].clone(), similarity);
        let nearest = [near(1, 0.8), near(0, 0.7), near(2, 0.6)];
        let found = found(&graph, &question, &nearest);
        assert_eq!(found[&1], 1.0);
        assert!((found[&0] - 1.5).abs() < 1e-9);
        assert_eq!(found[&2], 0.0);
    }

    #[test]
    fn a_hit_that_is_not_in_the_index_is_no_entry() {
        let symbols = [symbol("expireSession", "a.ts", "")];
        let graph = CallGraph::new(&symbols, &[]);
        let gone = [(symbol("gone", "z.ts", ""), 0.8)];
        assert!(found(&graph, &Question::new("billing"), &gone).is_empty());
        // One hit is as near as any.
        let one = [(symbols[0].clone(), 0.8)];
        assert_eq!(
            found(&graph, &Question::new("billing"), &one),
            FxHashMap::from_iter([(0, 1.0)])
        );
    }
}
