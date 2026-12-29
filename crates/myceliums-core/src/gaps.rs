//! What a graph walk did not follow, in words an agent acts on (#169).
//!
//! The #163 outcome study lost sessions where an agent answered from one
//! `trace_flow` result that was partial without saying so. Every walk that
//! can stop early — `trace_flow`, `find_callers`/`find_callees` with a
//! depth, `impact_of_change` — now names each place it stopped:
//!
//! * **depth limit**: symbols at the last depth whose edges lead further,
//!   and how many symbols one more hop would add;
//! * **unlinked calls made** by the walked symbols: call sites the resolver
//!   could not link though they may reach project code — more than
//!   [`crate::MAX_AMBIGUOUS_TARGETS`] candidates (the #139 cap), a
//!   project name nothing in scope binds, a call through a variable or
//!   callback. A flow may go on through them;
//! * **unlinked call sites named like** a walked symbol: callers no edge
//!   shows. Here a call by the name of a library method counts too
//!   (`payload.items()` for the project's `items`). Among the calls made it
//!   does not: nearly every function maps, copies or joins something;
//! * **uses that never get an edge** (#255): naming a type, inheriting from a
//!   class, reading a constant or variable, importing any of them;
//! * a tool-specific cut (a page, chains longer than the listed window).
//!
//! The MCP tools and the `myc` navigation commands render the reasons with
//! the exact call that continues the walk, each in its own syntax. Nothing
//! here claims completeness when nothing was cut: the graph stays a
//! heuristic, and the agent guidance says so.

use crate::navigation::DepthCut;
use crate::resolver::{CallResolutionStats, UnlinkedCall, UnlinkedReason};
use myceliums_storage::{CodeSymbol, SymbolKind};
use std::collections::{BTreeMap, BTreeSet};

/// Examples listed per reason.
const EXAMPLES: usize = 5;

/// What a walk did not follow.
#[derive(Debug, Default)]
pub struct Gaps<'a> {
    /// Reasons that are specific to one tool, already worded.
    pub other: Vec<String>,
    /// Extra branches those reasons stand for.
    pub other_branches: usize,
    /// The depth limit and what it cut, when it cut anything.
    pub depth: Option<(u32, DepthCut<'a>)>,
    /// Calls made by walked symbols that got no edge, walk order.
    pub unlinked_out: Vec<(&'a CodeSymbol, &'a UnlinkedCall)>,
    /// Unlinked call sites named like walked symbols: name → count.
    pub unlinked_in: Vec<(String, usize)>,
    /// The index holds no record of unlinked calls (written before #169,
    /// or not at all): the calls this walk cannot follow are unknown.
    pub record_missing: bool,
    /// Walked symbols in files re-indexed incrementally since the last full
    /// analysis: their unlinked calls are unknown.
    pub unknown: BTreeSet<&'a str>,
    /// Files re-indexed incrementally since the last full analysis, when the
    /// walk counts unlinked call sites by name: the call sites in them are
    /// unknown, wherever the walked symbols are.
    pub unknown_call_site_files: usize,
    /// Definitions asked about that code can use without an edge: types,
    /// classes, constants and variables.
    pub used_without_edge: Vec<&'a CodeSymbol>,
    /// The file asked about: importing it alone makes no edge.
    pub imported_without_edge: Option<&'a str>,
}

impl<'a> Gaps<'a> {
    /// Records the depth cut of a walk limited to `depth`, if it cut
    /// anything.
    pub fn depth_cut(&mut self, depth: u32, cut: DepthCut<'a>) {
        if cut.is_cut() {
            self.depth = Some((depth, cut));
        }
    }

    /// Records the calls `symbols` make that got no edge.
    pub fn unlinked_out_of(
        &mut self,
        stats: Option<&'a CallResolutionStats>,
        symbols: impl IntoIterator<Item = &'a CodeSymbol>,
    ) {
        let Some(stats) = stats.filter(|s| s.records_unlinked_calls()) else {
            self.record_missing = true;
            return;
        };
        for symbol in symbols {
            if stats.is_stale(&symbol.file_path) {
                self.unknown.insert(&symbol.uid);
                continue;
            }
            let calls = stats.unlinked_from(&symbol.file_path, &symbol.qualified_name);
            let may_reach_project = |c: &&UnlinkedCall| c.reason != UnlinkedReason::LibraryMethod;
            let calls = calls.iter().filter(may_reach_project);
            self.unlinked_out.extend(calls.map(|call| (symbol, call)));
        }
    }

    /// Records the unlinked call sites named like `symbols` (once per
    /// language family and name). As on the callees side, a record from
    /// before the per-call record is unknown, and so are the call sites in
    /// files re-indexed incrementally since the last full analysis (their
    /// counts were dropped).
    pub fn unlinked_into(
        &mut self,
        stats: Option<&CallResolutionStats>,
        symbols: impl IntoIterator<Item = &'a CodeSymbol>,
    ) {
        let Some(stats) = stats.filter(|s| s.records_unlinked_calls()) else {
            self.record_missing = true;
            return;
        };
        self.unknown_call_site_files = stats.stale_files.len();
        let mut seen: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for symbol in symbols {
            let Some(family) = crate::language_family(&symbol.file_path) else {
                continue;
            };
            let count = stats.unlinked_named(family, &symbol.name);
            if count > 0 {
                seen.insert((family, symbol.name.as_str()), count);
            }
        }
        let mut named: Vec<(String, usize)> = seen
            .into_iter()
            .map(|((_, name), count)| (name.to_string(), count))
            .collect();
        named.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        self.unlinked_in.extend(named);
    }

    /// Records who may use the changed definitions without an edge that says
    /// so. `file` is the file they fill, when the question was about it.
    pub fn uses_without_edge(&mut self, changed: &[&'a CodeSymbol], file: Option<&'a str>) {
        use SymbolKind::{Class, Constant, Enum, Interface, TypeAlias, Variable};
        self.imported_without_edge = file;
        if file.is_none() {
            self.used_without_edge = changed
                .iter()
                .filter(|symbol| {
                    matches!(
                        symbol.kind,
                        Class | Constant | Enum | Interface | TypeAlias | Variable
                    )
                })
                .copied()
                .collect();
        }
    }

    /// Whether anything was left out.
    pub fn is_empty(&self) -> bool {
        self.other.is_empty()
            && self.depth.is_none()
            && self.unlinked_out.is_empty()
            && self.unlinked_in.is_empty()
            && !self.record_missing
            && self.unknown.is_empty()
            && self.unknown_call_site_files == 0
            && self.used_without_edge.is_empty()
            && self.imported_without_edge.is_none()
    }

    /// Places the walk did not follow: symbols one more hop would add,
    /// call sites without an edge, and what the tool-specific reasons count.
    pub fn branches(&self) -> usize {
        self.other_branches
            + self.depth.as_ref().map_or(0, |(_, cut)| cut.beyond)
            + self.unlinked_out.len()
            + self.unlinked_in.iter().map(|(_, n)| n).sum::<usize>()
    }

    /// One line per reason. `noun` names what the walk lists (`callers`,
    /// `dependents`, `callees`, `symbols`).
    pub fn reasons(&self, noun: &str) -> Vec<String> {
        let mut out = self.other.clone();
        if let Some((depth, cut)) = &self.depth {
            let names: Vec<String> = cut
                .frontier
                .iter()
                .take(EXAMPLES)
                .map(|s| format!("`{}`", s.name))
                .collect();
            let more = more(cut.frontier.len());
            out.push(format!(
                "depth limit {depth}: {} more {noun} one step further, through {} symbol(s) at depth {depth}: {}{more}",
                cut.beyond,
                cut.frontier.len(),
                names.join(", ")
            ));
        }
        if !self.unlinked_out.is_empty() {
            let mut by_reason: BTreeMap<UnlinkedReason, usize> = BTreeMap::new();
            for (_, call) in &self.unlinked_out {
                *by_reason.entry(call.reason).or_default() += 1;
            }
            let counts: Vec<String> = by_reason
                .iter()
                .map(|(reason, n)| format!("{n} {}", reason.describe()))
                .collect();
            let examples: Vec<String> = self
                .unlinked_out
                .iter()
                .take(EXAMPLES)
                .map(|(caller, call)| {
                    format!(
                        "`{}` -> `{}` ({}:{})",
                        caller.name, call.name, caller.file_path, call.line
                    )
                })
                .collect();
            out.push(format!(
                "{} call(s) made here got no CALLS edge ({}), so the flow may continue unseen: {}{}",
                self.unlinked_out.len(),
                counts.join(", "),
                examples.join(", "),
                more(self.unlinked_out.len())
            ));
        }
        if !self.unlinked_in.is_empty() {
            let total: usize = self.unlinked_in.iter().map(|(_, n)| n).sum();
            let names: Vec<String> = self
                .unlinked_in
                .iter()
                .take(EXAMPLES)
                .map(|(name, n)| format!("`{name}` ({n})"))
                .collect();
            out.push(format!(
                "{total} call site(s) named like a symbol here got no CALLS edge (more than {} candidates, the name of a library method, or not bound in scope), so callers may be missing: {}{}",
                crate::MAX_AMBIGUOUS_TARGETS,
                names.join(", "),
                more(self.unlinked_in.len())
            ));
        }
        if self.record_missing {
            out.push(
                "the calls this walk cannot follow are unknown: the index predates their record \
                 (a full analysis records them)"
                    .to_string(),
            );
        }
        if !self.unknown.is_empty() {
            out.push(format!(
                "unlinked calls unknown for {} symbol(s) in files changed since the last full \
                 analysis (a full analysis records them)",
                self.unknown.len()
            ));
        }
        if self.unknown_call_site_files > 0 {
            out.push(format!(
                "unlinked call sites unknown in {} file(s) changed since the last full analysis \
                 (a full analysis records them)",
                self.unknown_call_site_files
            ));
        }
        if !self.used_without_edge.is_empty() {
            let names: Vec<String> = self
                .used_without_edge
                .iter()
                .take(EXAMPLES)
                .map(|symbol| format!("`{}`", symbol.name))
                .collect();
            out.push(format!(
                "code that names a type, inherits from a class or reads a constant or variable \
                 gets no edge to it, so users may be missing: {}{}",
                names.join(", "),
                more(self.used_without_edge.len())
            ));
        }
        if let Some(file) = self.imported_without_edge {
            out.push(format!(
                "a file that only imports types, classes, constants or variables gets no edge, \
                 so importers of {file} may be missing"
            ));
        }
        out
    }

    /// Whether only a full analysis can say what this walk could not follow
    /// ([`record_missing`](Self::record_missing) or
    /// [`unknown`](Self::unknown)).
    pub fn needs_full_analysis(&self) -> bool {
        self.record_missing || !self.unknown.is_empty() || self.unknown_call_site_files > 0
    }

    /// The `Incomplete:` block of a text result, with `next` as the last
    /// line; empty when nothing was cut.
    pub fn block(&self, noun: &str, next: &str) -> String {
        if self.is_empty() {
            return String::new();
        }
        let mut out = match self.branches() {
            0 => "Incomplete (extent unknown):\n".to_string(),
            n => format!("Incomplete ({n} branch(es) not followed):\n"),
        };
        for reason in self.reasons(noun) {
            out.push_str(&format!("  - {reason}\n"));
        }
        out.push_str(&format!("Next: {next}\n"));
        out
    }

    /// The next steps where only the source knows more: read it.
    pub fn read_the_source(&self) -> Vec<String> {
        let mut next = Vec::new();
        if !self.unlinked_out.is_empty() {
            next.push("read the source at the lines listed above".to_string());
        } else if let Some((name, _)) = self.unlinked_in.first() {
            next.push(format!(
                "search the source for `{name}(` (grep): those call sites may call it"
            ));
        }
        if let Some(symbol) = self.used_without_edge.first() {
            next.push(format!("search the source for `{}` (grep)", symbol.name));
        }
        if let Some(file) = self.imported_without_edge {
            let module = module_name(file);
            next.push(format!(
                "search the source for imports of `{module}` (grep)"
            ));
        }
        next
    }
}

/// The name that imports know a file by: its own without the extension, or
/// that of the directory it stands for.
fn module_name(file: &str) -> &str {
    let mut parts = file.rsplit('/');
    let name = parts.next().unwrap_or(file);
    let name = name.rsplit_once('.').map_or(name, |(name, _)| name);
    match name {
        "__init__" | "index" | "mod" => parts.next().unwrap_or(name),
        _ => name,
    }
}

/// `, +N more` when a list of `len` items was cut to [`EXAMPLES`].
fn more(len: usize) -> String {
    if len > EXAMPLES {
        format!(", +{} more", len - EXAMPLES)
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myceliums_storage::SymbolKind;

    fn sym(name: &str, file: &str) -> CodeSymbol {
        CodeSymbol {
            uid: name.into(),
            name: name.into(),
            qualified_name: name.into(),
            kind: SymbolKind::Function,
            file_path: file.into(),
            start_line: 1,
            end_line: 9,
            signature: String::new(),
            content: String::new(),
            repo_id: "r".into(),
            metadata: None,
        }
    }

    #[test]
    fn a_missing_or_stale_record_is_a_reason_not_silence() {
        let a = sym("a", "src/a.ts");
        let mut gaps = Gaps::default();
        gaps.unlinked_out_of(None, [&a]);
        assert!(gaps.needs_full_analysis() && !gaps.is_empty());
        assert!(gaps.reasons("callees")[0].contains("the index predates their record"));

        let old = CallResolutionStats::default();
        let mut gaps = Gaps::default();
        gaps.unlinked_out_of(Some(&old), [&a]);
        assert!(gaps.record_missing, "a record from before #169");

        let mut stale = CallResolutionStats {
            version: myceliums_storage::schema::CALL_RECORD_VERSION,
            ..Default::default()
        };
        stale.forget_files(["src/a.ts"]);
        let mut gaps = Gaps::default();
        gaps.unlinked_out_of(Some(&stale), [&a]);
        assert!(!gaps.record_missing);
        assert_eq!(
            gaps.reasons("callees"),
            ["unlinked calls unknown for 1 symbol(s) in files changed since the last full analysis (a full analysis records them)"]
        );

        // The callers side alike: an old record is unknown, and call sites
        // in changed files are.
        let mut gaps = Gaps::default();
        gaps.unlinked_into(Some(&old), [&a]);
        assert!(gaps.record_missing && gaps.unlinked_in.is_empty());
        let mut gaps = Gaps::default();
        gaps.unlinked_into(Some(&stale), [&a]);
        assert!(!gaps.record_missing && gaps.needs_full_analysis());
        assert_eq!(
            gaps.reasons("callers"),
            ["unlinked call sites unknown in 1 file(s) changed since the last full analysis (a full analysis records them)"]
        );
    }

    #[test]
    fn nothing_cut_says_nothing() {
        let gaps = Gaps::default();
        assert!(gaps.is_empty());
        assert_eq!(gaps.block("callers", "x"), "");
    }

    #[test]
    fn uses_that_get_no_edge_are_named() {
        let function = sym("run", "src/app.py");
        let base = CodeSymbol {
            kind: SymbolKind::Class,
            ..sym("Base", "src/app.py")
        };
        let mut gaps = Gaps::default();
        gaps.uses_without_edge(&[&function], None);
        assert!(gaps.is_empty());

        gaps.uses_without_edge(&[&function, &base], None);
        assert_eq!(
            gaps.reasons("dependents"),
            ["code that names a type, inherits from a class or reads a constant or variable gets no edge to it, so users may be missing: `Base`"]
        );
        assert_eq!(
            gaps.read_the_source(),
            ["search the source for `Base` (grep)"]
        );
        assert!(gaps
            .block("dependents", "x")
            .starts_with("Incomplete (extent unknown):\n"));

        // Of a file, even one without definitions.
        let mut gaps = Gaps::default();
        gaps.uses_without_edge(&[], Some("src/globals.py"));
        assert_eq!(
            gaps.reasons("dependents"),
            ["a file that only imports types, classes, constants or variables gets no edge, so importers of src/globals.py may be missing"]
        );
        assert_eq!(
            gaps.read_the_source(),
            ["search the source for imports of `globals` (grep)"]
        );
    }

    #[test]
    fn a_file_can_stand_for_its_directory() {
        assert_eq!(module_name("src/flask/globals.py"), "globals");
        assert_eq!(module_name("src/flask/json/__init__.py"), "json");
        assert_eq!(module_name("web/src/components/index.ts"), "components");
        assert_eq!(module_name("index.js"), "index");
        assert_eq!(module_name("web/user.service.ts"), "user.service");
    }

    #[test]
    fn every_reason_is_counted_and_named() {
        let (a, b) = (sym("a", "src/a.ts"), sym("b", "src/b.ts"));
        let mut stats = CallResolutionStats {
            version: myceliums_storage::schema::CALL_RECORD_VERSION,
            ..Default::default()
        };
        stats
            .unlinked_by_caller
            .entry("src/a.ts".into())
            .or_default()
            .insert(
                "a".into(),
                vec![
                    UnlinkedCall {
                        name: "cb".into(),
                        line: 4,
                        reason: UnlinkedReason::ThroughVariable,
                    },
                    UnlinkedCall {
                        name: "fetch".into(),
                        line: 6,
                        reason: UnlinkedReason::TooManyCandidates,
                    },
                    // No gap: nearly always an array's or a string's.
                    UnlinkedCall {
                        name: "map".into(),
                        line: 7,
                        reason: UnlinkedReason::LibraryMethod,
                    },
                ],
            );
        stats
            .unlinked_by_name
            .entry("js".into())
            .or_default()
            .insert("b".into(), 3);
        let mut gaps = Gaps::default();
        gaps.depth_cut(
            2,
            DepthCut {
                frontier: vec![&b],
                beyond: 4,
            },
        );
        gaps.unlinked_out_of(Some(&stats), [&a, &b]);
        gaps.unlinked_into(Some(&stats), [&a, &b]);
        assert_eq!(gaps.branches(), 4 + 2 + 3);
        let reasons = gaps.reasons("callees");
        assert_eq!(
            reasons[0],
            "depth limit 2: 4 more callees one step further, through 1 symbol(s) at depth 2: `b`"
        );
        assert!(
            reasons[1].starts_with("2 call(s) made here got no CALLS edge (1 more than 2 candidates, 1 through a variable or callback)"),
            "{}",
            reasons[1]
        );
        assert!(
            reasons[1].contains("`a` -> `cb` (src/a.ts:4)"),
            "{}",
            reasons[1]
        );
        assert!(
            reasons[2].starts_with("3 call site(s) named like"),
            "{}",
            reasons[2]
        );
        let block = gaps.block("callees", "find_callees(symbol_name=\"a\", depth=3)");
        assert!(block.starts_with("Incomplete (9 branch(es) not followed):\n  - depth limit 2"));
        assert!(block.ends_with("Next: find_callees(symbol_name=\"a\", depth=3)\n"));
    }
}
