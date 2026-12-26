//! The call graph by symbol position: what [`super::relevance`] spreads over
//! and [`super::flow`] walks.

use std::collections::hash_map::Entry;

use myceliums_storage::{CodeSymbol, Relationship};
use rustc_hash::FxHashMap;

use crate::dispatch::{DispatchIndex, MAX_LISTED_IMPLEMENTATIONS};
use crate::leads_to::How;
use crate::navigation::{lead_of, FLOW};
use crate::CallResolution;

/// A symbol, by its position in the searched table.
pub(super) type Node = usize;

/// A call to or from another symbol, or a use that leads there without one
/// (#220).
#[derive(Debug, Clone, Copy)]
pub(super) struct Link<'a> {
    /// The symbol at the other end.
    pub(super) to: Node,
    /// How sure the edge is, from 0 to 1: how the call was resolved, times
    /// how likely dispatch picks this implementation.
    pub(super) certainty: f64,
    /// Whether nothing but the name of the called function speaks for the
    /// call.
    pub(super) by_name_only: bool,
    /// The overridden method the call names, for a link through dynamic
    /// dispatch (#190).
    pub(super) through: Option<&'a CodeSymbol>,
    /// How it leads there, when it is no call.
    pub(super) how: Option<How>,
    /// The line of the call.
    pub(super) line: Option<u32>,
}

/// CALLS and LEADS_TO edges both ways, with the implementations a call may
/// reach.
pub(super) struct CallGraph<'a> {
    pub(super) symbols: &'a [CodeSymbol],
    position: FxHashMap<&'a str, Node>,
    callees: Vec<Vec<Link<'a>>>,
    callers: Vec<Vec<Link<'a>>>,
    /// The files whose code outside every definition uses a symbol (#220),
    /// with the line of the use.
    files: FxHashMap<Node, Vec<(String, u32)>>,
}

impl<'a> CallGraph<'a> {
    pub(super) fn new(symbols: &'a [CodeSymbol], relationships: &'a [Relationship]) -> Self {
        let position: FxHashMap<&str, Node> = symbols
            .iter()
            .enumerate()
            .map(|(i, s)| (s.uid.as_str(), i))
            .collect();
        let dispatch = DispatchIndex::new(relationships);
        let mut calls = Calls::default();
        let mut files: FxHashMap<Node, Vec<(String, u32)>> = FxHashMap::default();
        for call in relationships.iter().filter(|r| FLOW.contains(&r.kind)) {
            let Some(&callee) = position.get(call.target_uid.as_str()) else {
                continue;
            };
            let lead = lead_of(call);
            let Some(&caller) = position.get(call.source_uid.as_str()) else {
                if let Some((file, line)) = lead.and_then(|lead| Some((lead.file?, lead.line))) {
                    files.entry(callee).or_default().push((file, line));
                }
                continue;
            };
            // Without a call there is an edge only when the target is certain.
            let certainty = lead.as_ref().map_or_else(|| certainty(call), |_| 1.0);
            let direct = Link {
                to: callee,
                certainty,
                by_name_only: certainty < 1.0,
                through: None,
                how: lead.as_ref().map(|lead| lead.how),
                line: lead.map(|lead| lead.line).or_else(|| call_line(call)),
            };
            calls.add(caller, direct);
            if !dispatch.dispatches(call) {
                continue;
            }
            let implementations = dispatch.implementations(&call.target_uid);
            for implementation in implementations.iter().take(MAX_LISTED_IMPLEMENTATIONS) {
                if let Some(&to) = position.get(implementation.other) {
                    let likely = f64::from(implementation.confidence.confidence());
                    calls.add(
                        caller,
                        Link {
                            to,
                            certainty: certainty * likely,
                            through: Some(&symbols[callee]),
                            ..direct
                        },
                    );
                }
            }
        }
        let mut callees = vec![Vec::new(); symbols.len()];
        let mut callers = vec![Vec::new(); symbols.len()];
        for (caller, link) in calls.links {
            callees[caller].push(link);
            callers[link.to].push(Link { to: caller, ..link });
        }
        Self {
            symbols,
            position,
            callees,
            callers,
            files,
        }
    }

    /// Where the symbol `uid` is in the table.
    pub(super) fn position(&self, uid: &str) -> Option<Node> {
        self.position.get(uid).copied()
    }

    pub(super) fn callees(&self, node: Node) -> &[Link<'a>] {
        &self.callees[node]
    }

    pub(super) fn callers(&self, node: Node) -> &[Link<'a>] {
        &self.callers[node]
    }

    /// The files that use the symbol outside every definition, and where.
    pub(super) fn files(&self, node: Node) -> &[(String, u32)] {
        self.files.get(&node).map_or(&[], Vec::as_slice)
    }
}

/// The calls of a repository, one per caller and callee: the surest.
#[derive(Default)]
struct Calls<'a> {
    links: Vec<(Node, Link<'a>)>,
    /// Where the call from one symbol to another is in `links`.
    known: FxHashMap<(Node, Node), usize>,
}

impl<'a> Calls<'a> {
    fn add(&mut self, caller: Node, link: Link<'a>) {
        if caller == link.to {
            // Recursion explains nothing.
            return;
        }
        match self.known.entry((caller, link.to)) {
            Entry::Vacant(new) => {
                new.insert(self.links.len());
                self.links.push((caller, link));
            }
            Entry::Occupied(known) => {
                let (_, known) = &mut self.links[*known.get()];
                if known.certainty < link.certainty {
                    *known = link;
                }
            }
        }
    }
}

/// How sure a CALLS edge is, by how its call was resolved.
fn certainty(call: &Relationship) -> f64 {
    match CallResolution::from_metadata(&call.metadata) {
        Some(CallResolution::Exact | CallResolution::Import) => 1.0,
        Some(CallResolution::NameMatch) | None => 0.6,
        Some(CallResolution::Ambiguous) => 0.3,
    }
}

/// The line in a CALLS edge's metadata (`line:<n>;...`).
fn call_line(call: &Relationship) -> Option<u32> {
    call.metadata
        .split(';')
        .find_map(|part| part.strip_prefix("line:"))?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explore::test_index::{call, symbol};
    use myceliums_storage::RelationshipKind;

    #[test]
    fn a_pair_of_symbols_has_one_link_the_surest() {
        let symbols = [symbol("a", "a.ts", ""), symbol("b", "b.ts", "")];
        let calls = [
            call(&symbols[0], &symbols[1], 3, "ambiguous"),
            call(&symbols[0], &symbols[1], 7, "import"),
            call(&symbols[0], &symbols[1], 9, "name-match"),
            call(&symbols[0], &symbols[0], 4, "exact"),
        ];
        let graph = CallGraph::new(&symbols, &calls);
        let [link] = graph.callees(0) else {
            panic!("{:?}", graph.callees(0));
        };
        assert_eq!((link.to, link.certainty, link.line), (1, 1.0, Some(7)));
        assert_eq!(graph.callers(1).len(), 1);
        assert_eq!(graph.callers(1)[0].to, 0);
        assert!(graph.callers(0).is_empty());
    }

    /// #220: `<Card />` leads from the component around it to `Card`.
    #[test]
    fn a_use_without_a_call_is_a_sure_link() {
        let symbols = [symbol("Page", "a.tsx", ""), symbol("Card", "b.tsx", "")];
        let mut lead = call(&symbols[0], &symbols[1], 0, "");
        lead.kind = RelationshipKind::LeadsTo;
        lead.metadata = r#"{"how":"component","line":12}"#.to_string();
        let leads = [lead];
        let graph = CallGraph::new(&symbols, &leads);
        let [link] = graph.callees(0) else {
            panic!("{:?}", graph.callees(0));
        };
        assert_eq!((link.to, link.certainty, link.line), (1, 1.0, Some(12)));
        assert_eq!(link.how, Some(How::Component));
        assert!(!link.by_name_only);
    }

    /// A helper that half of a large repository calls.
    #[test]
    fn many_callers_of_one_function_are_no_problem() {
        let symbols: Vec<CodeSymbol> = (0..50_000)
            .map(|i| symbol(&format!("f{i}"), "a.ts", ""))
            .collect();
        let calls: Vec<Relationship> = symbols[1..]
            .iter()
            .map(|caller| call(caller, &symbols[0], 1, "exact"))
            .collect();
        let started = std::time::Instant::now();
        let graph = CallGraph::new(&symbols, &calls);
        assert_eq!(graph.callers(0).len(), symbols.len() - 1);
        // Comparing every caller with every other one takes minutes here.
        assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    }

    #[test]
    fn a_call_of_an_interface_method_reaches_its_implementations() {
        let symbols = [
            symbol("Service.run", "service.ts", ""),
            symbol("Store.get", "store.ts", ""),
            symbol("MemoryStore.get", "memory.ts", ""),
        ];
        let mut overrides = call(&symbols[2], &symbols[1], 0, "exact");
        overrides.kind = RelationshipKind::Overrides;
        overrides.metadata = "overrides:abstract;impls:1;confidence:0.9".to_string();
        for (label, is_guess) in [("exact", false), ("name-match", true)] {
            let calls = [call(&symbols[0], &symbols[1], 5, label), overrides.clone()];
            let graph = CallGraph::new(&symbols, &calls);
            let implementation = graph.callees(0).iter().find(|link| link.to == 2).unwrap();
            assert_eq!(
                implementation.through.map(|s| s.qualified_name.as_str()),
                Some("Store.get")
            );
            assert!(implementation.certainty < 1.0);
            // Which implementation runs is open; whether the interface is
            // called at all is another question.
            assert_eq!(implementation.by_name_only, is_guess, "{label}");
        }
    }
}
