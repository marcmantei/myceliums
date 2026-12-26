//! Which symbols a question is about.
//!
//! A search hit and a symbol whose own description says the question's words
//! ([`super::description`]) are only where the answer starts: what they call
//! and who calls them explains how they work together, and rarely repeats
//! the question's words. So relevance starts there and at the symbols the
//! question names, and spreads over the call graph (a random walk that keeps
//! returning to its start, "personalized PageRank"). A function that several
//! of them call or are called by gathers more than one next to a single hit;
//! one the whole repository calls (a logger) gathers little.
//!
//! The constants were tuned with `explore-eval` on the development split of
//! the real-repository queries (`crates/myceliums-benchmarks/real-repos`).

use myceliums_storage::{CodeSymbol, SymbolKind};
use rustc_hash::{FxHashMap, FxHashSet};

use super::call_graph::{CallGraph, Node};
use super::description::described;
use super::question::Question;
use crate::navigation::{
    is_code_definition, is_navigable, named_identifiers, qualified_suffix_matches,
};

/// Symbols the relevance starts from, apart from those the question names.
const STARTING_POINTS: usize = 40;
/// What a search hit counts against a symbol's own description.
const FOUND_WEIGHT: f64 = 0.25;
const DESCRIBED_WEIGHT: f64 = 0.75;
/// Weight of a symbol the question names, against 1 for the best start;
/// shared among its namesakes.
const NAMED_WEIGHT: f64 = 2.0;
/// A name with more namesakes than this says too little to start from.
const MAX_NAMESAKES: usize = 8;
/// Weight of each definition in a file the question names.
const NAMED_FILE_WEIGHT: f64 = 0.5;
/// What the best symbol reached over the call graph gets.
const SPREAD_WEIGHT: f64 = 0.6;
/// Chance per step to return to the start.
const RESTART: f64 = 0.3;
const ITERATIONS: usize = 20;
/// Calls the relevance may travel.
const SPREAD_HOPS: usize = 2;
/// Going to a caller, against 1 for going to a callee: what a function does
/// explains it better than who uses it.
const CALLER_SHARE: f64 = 0.5;

/// Symbols with how much a question is about them.
pub(super) struct Relevance {
    /// Most relevant first.
    pub(super) ranked: Vec<(Node, f64)>,
    /// The symbols the question names.
    pub(super) named: FxHashSet<Node>,
}

impl Relevance {
    /// `found` is how well the searches found each symbol.
    pub(super) fn new(
        graph: &CallGraph,
        question: &Question,
        found: &FxHashMap<Node, f64>,
    ) -> Self {
        let named = named_symbols(graph.symbols, question);
        let mut start: FxHashMap<Node, f64> = named.iter().copied().collect();
        for (node, weight) in starting_points(graph.symbols, question, found) {
            *start.entry(node).or_default() += weight;
        }
        let belongs = |node: Node| shows(&graph.symbols[node], question);
        for (node, share) in spread(graph, &start, belongs) {
            *start.entry(node).or_default() += SPREAD_WEIGHT * share;
        }
        let mut ranked: Vec<(Node, f64)> = start.into_iter().collect();
        ranked.sort_by(|a, b| {
            let place = |node: Node| {
                let s = &graph.symbols[node];
                (s.file_path.as_str(), s.start_line, s.uid.as_str())
            };
            b.1.total_cmp(&a.1)
                .then_with(|| place(a.0).cmp(&place(b.0)))
        });
        Self {
            ranked,
            named: named.into_iter().map(|(node, _)| node).collect(),
        }
    }
}

/// Whether a symbol belongs in an answer: a function or type, and test code
/// only when the question is about tests.
pub(super) fn shows(symbol: &CodeSymbol, question: &Question) -> bool {
    is_navigable(&symbol.kind) && (question.about_tests || !symbol.is_test())
}

/// The symbols a search `found` and those whose description says the
/// question's words, the best one with weight 1.
fn starting_points(
    symbols: &[CodeSymbol],
    question: &Question,
    found: &FxHashMap<Node, f64>,
) -> Vec<(Node, f64)> {
    let mut starts: Vec<(Node, f64)> = described(symbols, question)
        .shares
        .into_iter()
        .enumerate()
        .map(|(node, described)| {
            let found = found.get(&node).copied().unwrap_or(0.0);
            (node, FOUND_WEIGHT * found + DESCRIBED_WEIGHT * described)
        })
        .filter(|(node, weight)| *weight > 0.0 && shows(&symbols[*node], question))
        .collect();
    starts.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    starts.truncate(STARTING_POINTS);
    let best = starts.first().map_or(1.0, |(_, weight)| *weight);
    for (_, weight) in &mut starts {
        *weight /= best;
    }
    starts
}

/// The symbols the question names, by identifier or by file, with their
/// weight.
pub(super) fn named_symbols(symbols: &[CodeSymbol], question: &Question) -> Vec<(Node, f64)> {
    let mut named: FxHashMap<Node, f64> = FxHashMap::default();
    let carriers = |name: &str| -> Vec<Node> {
        let of_kind = |shown: fn(&SymbolKind) -> bool| -> Vec<Node> {
            let carriers = symbols.iter().enumerate();
            carriers
                .filter(|(_, s)| shown(&s.kind) && carries_name(s, name))
                .map(|(i, _)| i)
                .collect()
        };
        let carriers = of_kind(is_navigable);
        if !carriers.is_empty() {
            return carriers;
        }
        // A constant or a variable, which are rarely what is asked for.
        of_kind(is_code_definition)
    };
    for name in &question.identifiers {
        let mut namesakes = carriers(name);
        if namesakes.is_empty() {
            // `c.executionCtx`, where `c` is a variable. `package.json` is
            // none: only the shape of the last part says that it is a name.
            let last = name.rsplit(['.', ':']).next().unwrap_or(name);
            if last.len() < name.len() && named_identifiers(last) == [last] {
                namesakes = carriers(last);
            }
        }
        if namesakes.iter().any(|&i| !symbols[i].is_test()) {
            namesakes.retain(|&i| !symbols[i].is_test());
        }
        if namesakes.is_empty() || namesakes.len() > MAX_NAMESAKES {
            continue;
        }
        let weight = NAMED_WEIGHT / namesakes.len() as f64;
        for node in namesakes {
            let known = named.entry(node).or_default();
            *known = known.max(weight);
        }
    }
    for file in &question.files {
        for (node, symbol) in symbols.iter().enumerate() {
            if is_navigable(&symbol.kind) && is_same_file(&symbol.file_path, file) {
                let known = named.entry(node).or_default();
                *known = known.max(NAMED_FILE_WEIGHT);
            }
        }
    }
    let mut named: Vec<(Node, f64)> = named.into_iter().collect();
    named.sort_by_key(|(node, _)| *node);
    named
}

/// Whether `named` in a question means the file at `path`: the same path, its
/// end, or a longer one (an absolute path) that ends with it.
fn is_same_file(path: &str, named: &str) -> bool {
    let ends_with = |long: &str, short: &str| {
        long.strip_suffix(short)
            .is_some_and(|before| before.is_empty() || before.ends_with('/'))
    };
    ends_with(path, named) || ends_with(named, path)
}

/// Whether `name` (`get`, `Store.get`, `Store::get`) means `symbol`.
fn carries_name(symbol: &CodeSymbol, name: &str) -> bool {
    let short = name.rsplit(['.', ':']).next().unwrap_or(name);
    symbol.name == name
        || (symbol.name == short && qualified_suffix_matches(&symbol.qualified_name, name))
}

/// Where a random walk from `start` over the calls spends its time, as a
/// share of the most visited symbol's. It visits only symbols that `belongs`
/// accepts, at most [`SPREAD_HOPS`] calls away.
fn spread(
    graph: &CallGraph,
    start: &FxHashMap<Node, f64>,
    belongs: impl Fn(Node) -> bool,
) -> Vec<(Node, f64)> {
    let near = within_reach(graph, start, belongs);
    let place: FxHashMap<Node, usize> = near.iter().enumerate().map(|(i, &n)| (n, i)).collect();
    let steps: Vec<Vec<(usize, f64)>> = near
        .iter()
        .map(|&node| {
            let callees = graph.callees(node).iter().map(|link| (link, 1.0));
            let callers = graph.callers(node).iter().map(|link| (link, CALLER_SHARE));
            let mut steps: Vec<(usize, f64)> = callees
                .chain(callers)
                .filter_map(|(link, share)| {
                    let to = *place.get(&link.to)?;
                    Some((to, link.certainty * share / popularity(graph, link.to)))
                })
                .collect();
            let sum: f64 = steps.iter().map(|(_, weight)| weight).sum();
            for (_, weight) in &mut steps {
                *weight /= sum;
            }
            steps
        })
        .collect();

    let home: Vec<f64> = near
        .iter()
        .map(|node| start.get(node).copied().unwrap_or(0.0))
        .collect();
    let mut visits = home.clone();
    for _ in 0..ITERATIONS {
        let mut next: Vec<f64> = home.iter().map(|h| h * RESTART).collect();
        for (visits, steps) in visits.iter().zip(&steps) {
            for &(to, share) in steps {
                next[to] += (1.0 - RESTART) * visits * share;
            }
        }
        visits = next;
    }
    let most = visits.iter().copied().fold(f64::MIN_POSITIVE, f64::max);
    near.into_iter()
        .zip(visits)
        .map(|(node, visits)| (node, visits / most))
        .collect()
}

/// `start` and what is at most [`SPREAD_HOPS`] calls away through symbols
/// that `belongs` accepts, in an order that does not depend on hashing: sums
/// of floats do.
fn within_reach(
    graph: &CallGraph,
    start: &FxHashMap<Node, f64>,
    belongs: impl Fn(Node) -> bool,
) -> Vec<Node> {
    let mut near: Vec<Node> = start.keys().copied().collect();
    near.sort_unstable();
    let mut known: FxHashSet<Node> = near.iter().copied().collect();
    let mut from = 0;
    for _ in 0..SPREAD_HOPS {
        let until = near.len();
        for i in from..until {
            let node = near[i];
            for link in graph.callees(node).iter().chain(graph.callers(node)) {
                if belongs(link.to) && known.insert(link.to) {
                    near.push(link.to);
                }
            }
        }
        from = until;
    }
    near
}

/// How little a call to a symbol says: 1 for a function with a few callers,
/// growing slowly with their number.
fn popularity(graph: &CallGraph, node: Node) -> f64 {
    1.0 + (1.0 + graph.callers(node).len() as f64 / 8.0).ln()
}

/// Whether a symbol is a type: shown as an outline when it is long.
pub(super) fn is_type(kind: &SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Class
            | SymbolKind::Interface
            | SymbolKind::Enum
            | SymbolKind::TypeAlias
            | SymbolKind::Module
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explore::test_index::{call, symbol};
    use myceliums_storage::Relationship;

    /// The names of the relevant symbols, most relevant first.
    fn relevant(symbols: &[CodeSymbol], calls: &[Relationship], question: &str) -> Vec<String> {
        let graph = CallGraph::new(symbols, calls);
        Relevance::new(&graph, &Question::new(question), &FxHashMap::default())
            .ranked
            .iter()
            .map(|(node, _)| symbols[*node].qualified_name.clone())
            .collect()
    }

    #[test]
    fn what_several_starting_points_call_is_relevant_too() {
        let symbols = [
            symbol("openSession", "a.ts", ""),
            symbol("closeSession", "a.ts", ""),
            symbol("renew", "a.ts", ""),
            symbol("unrelated", "a.ts", ""),
        ];
        let calls = [
            call(&symbols[0], &symbols[2], 1, "exact"),
            call(&symbols[1], &symbols[2], 1, "exact"),
        ];
        let relevant = relevant(&symbols, &calls, "how are sessions handled");
        assert_eq!(relevant.len(), 3, "{relevant:?}");
        assert!(relevant.contains(&"renew".to_string()), "{relevant:?}");
    }

    #[test]
    fn a_symbol_the_question_names_comes_first() {
        let symbols = [
            symbol("tokenParser", "token/parser.ts", ""),
            symbol("Session.refresh", "a.ts", ""),
            symbol("refresh", "b.ts", ""),
        ];
        let ranked = relevant(&symbols, &[], "token parser after `Session.refresh`");
        assert_eq!(ranked[0], "Session.refresh");
        // The file counts for all it defines.
        let ranked = relevant(&symbols, &[], "what does a.ts do");
        assert_eq!(ranked, ["Session.refresh"]);
    }

    #[test]
    fn a_member_is_named_behind_the_variable_that_holds_its_object() {
        let symbols = [
            symbol("Context.executionCtx", "context.ts", ""),
            symbol("Response.json", "response.ts", ""),
        ];
        let named = |question: &str| named_symbols(&symbols, &Question::new(question)).len();
        assert_eq!(named("what does `c.executionCtx` return"), 1);
        assert_eq!(named("what does c.executionCtx return"), 1);
        assert_eq!(named("what does `Other.executionCtx` return"), 1);
        assert_eq!(named("bump the version in `package.json`"), 0);
    }

    #[test]
    fn a_file_is_named_by_any_end_of_its_path() {
        assert!(is_same_file("src/a.ts", "src/a.ts"));
        assert!(is_same_file("src/a.ts", "a.ts"));
        assert!(is_same_file("src/a.ts", "home/me/repo/src/a.ts"));
        assert!(!is_same_file("src/data.ts", "a.ts"));
        assert!(!is_same_file("src/a.ts", "lib/a.ts"));
    }

    #[test]
    fn a_name_that_many_symbols_carry_names_none() {
        let mut symbols: Vec<CodeSymbol> = (0..9)
            .map(|i| symbol("getValue", &format!("f{i}.ts"), ""))
            .collect();
        let named = |symbols: &[CodeSymbol]| {
            let graph = CallGraph::new(symbols, &[]);
            let question = Question::new("what is getValue");
            Relevance::new(&graph, &question, &FxHashMap::default())
                .named
                .len()
        };
        assert_eq!(named(&symbols), 0);
        symbols.pop();
        assert_eq!(named(&symbols), 8);
    }

    #[test]
    fn tests_are_relevant_only_when_asked_for() {
        let mut test = symbol("sessionExpires", "a.test.ts", "");
        test.metadata = Some(r#"{"test":true}"#.to_string());
        let symbols = [symbol("session", "a.ts", ""), test];
        let calls = [call(&symbols[1], &symbols[0], 1, "exact")];
        assert_eq!(relevant(&symbols, &calls, "session"), ["session"]);
        assert_eq!(relevant(&symbols, &calls, "session tests").len(), 2);
    }

    #[test]
    fn a_search_hit_starts_the_answer_without_any_word_in_common() {
        let symbols = [symbol("a", "a.ts", ""), symbol("b", "b.ts", "")];
        let graph = CallGraph::new(&symbols, &[]);
        let found = FxHashMap::from_iter([(1, 1.0)]);
        let relevance = Relevance::new(&graph, &Question::new("something else"), &found);
        assert_eq!(relevance.ranked.len(), 1);
        assert_eq!(relevance.ranked[0].0, 1);
    }
}
