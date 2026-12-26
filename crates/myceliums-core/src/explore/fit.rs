//! Whether an index has anything to say about a question.

use rustc_hash::FxHashMap;

use super::call_graph::{CallGraph, Node};
use super::description::described;
use super::question::Question;
use super::relevance::{named_symbols, shows};

/// The symbols that fit best, for [`Fit::in_one_file`].
const BEST: usize = 10;

/// How well an index fits a question.
///
/// The larger an index, the more of its symbols say two or three words of any
/// sentence. So a share alone says little; [`evidence`](Self::evidence) and
/// [`in_one_file`](Self::in_one_file) mean the same in every index.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Fit {
    /// Whether the question names a symbol or a file of the index.
    pub named: bool,
    /// The share of the question's words that one symbol says in its name,
    /// path or doc comment, from 0 to 1. A word that few symbols say counts
    /// more, one that none says most.
    pub share: f64,
    /// How many of the question's words that symbol says.
    pub words: usize,
    /// How far from chance it is that a symbol says as many of the question's
    /// words as one does: how rare they are together, against the number of
    /// symbols and of ways to pick so many words from the question, as a
    /// logarithm. At 0 one symbol of the index would do so if words met at
    /// random.
    pub evidence: f64,
    /// The part of the symbols that fit best that is in one file, from 0 to
    /// 1: what a project has is in some place.
    pub in_one_file: f64,
}

impl Fit {
    /// How well the best imaginable index fits `question`.
    pub(super) fn best(question: &Question) -> Self {
        let named = !question.identifiers.is_empty() || !question.files.is_empty();
        if question.only_asks {
            return Self {
                named,
                ..Self::default()
            };
        }
        let words = question.terms.len();
        Self {
            named,
            share: 1.0,
            words,
            // One word is as rare as the only symbol that says it.
            evidence: if words > 1 { f64::INFINITY } else { 0.0 },
            in_one_file: 1.0,
        }
    }

    pub(super) fn new(graph: &CallGraph, question: &Question) -> Self {
        let nothing_but_names = Self {
            named: !named_symbols(graph.symbols, question).is_empty(),
            ..Self::default()
        };
        if question.only_asks {
            return nothing_but_names;
        }
        let described = described(graph.symbols, question);
        let mut fitting: Vec<(Node, f64)> = described
            .shares
            .iter()
            .copied()
            .enumerate()
            .filter(|(node, share)| *share > 0.0 && shows(&graph.symbols[*node], question))
            .collect();
        fitting.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let Some(&(best, share)) = fitting.first() else {
            return nothing_but_names;
        };
        let rarest = fitting
            .iter()
            .map(|&(node, share)| {
                let picks = ln_choose(question.terms.len(), described.words[node]);
                share * described.whole - picks
            })
            .fold(f64::NEG_INFINITY, f64::max);
        Self {
            share,
            words: described.words[best],
            evidence: rarest - (described.candidates as f64).ln(),
            in_one_file: in_one_file(graph, &fitting),
            ..nothing_but_names
        }
    }
}

/// The logarithm of the number of ways to pick `k` of `n` things.
fn ln_choose(n: usize, k: usize) -> f64 {
    (0..k).map(|i| ((n - i) as f64 / (i + 1) as f64).ln()).sum()
}

/// The largest part of the [`BEST`] first of `fitting`, and of all that fit
/// as well as the last of these, that one file holds.
fn in_one_file(graph: &CallGraph, fitting: &[(Node, f64)]) -> f64 {
    let last = fitting[BEST.min(fitting.len()) - 1].1;
    let mut in_file: FxHashMap<&str, usize> = FxHashMap::default();
    let best = fitting.iter().take_while(|(_, share)| *share >= last);
    let mut count = 0;
    for (node, _) in best {
        count += 1;
        *in_file
            .entry(graph.symbols[*node].file_path.as_str())
            .or_default() += 1;
    }
    in_file.into_values().max().unwrap_or(0) as f64 / f64::from(count.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explore::test_index::symbol;
    use myceliums_storage::CodeSymbol;

    fn fit_in(symbols: &[CodeSymbol], question: &str) -> Fit {
        Fit::new(&CallGraph::new(symbols, &[]), &Question::new(question))
    }

    fn fit(question: &str) -> Fit {
        let symbols = [
            symbol("SessionStore.expire", "auth/session.ts", ""),
            symbol("Session.renew", "auth/session.ts", ""),
            symbol("render", "ui/page.ts", ""),
        ];
        fit_in(&symbols, question)
    }

    #[test]
    fn a_question_fits_as_far_as_one_symbol_says_its_words() {
        let whole = fit("how does a session expire");
        assert!(whole.share > 0.99, "{whole:?}");
        assert_eq!((whole.named, whole.words), (false, 2));
        let half = fit("how does an invoice expire");
        assert!((0.2..0.7).contains(&half.share), "{half:?}");
        assert_eq!(half.words, 1);
        // The words are in the index, but no symbol says both.
        assert!(fit("how is an expired page rendered").share < 0.8);
    }

    #[test]
    fn a_question_that_only_asks_fits_nothing() {
        for question in ["", "what does it do", "wie funktioniert das"] {
            assert_eq!(fit(question), Fit::default(), "{question}");
        }
    }

    #[test]
    fn a_name_of_the_index_is_told_apart_from_other_names() {
        assert!(fit("fix `SessionStore.expire`").named);
        assert!(fit("clean up auth/session.ts").named);
        assert!(!fit("fix `InvoiceStore.expire`").named);
    }

    /// `common` symbols that say "open" and as many that say "request", in a
    /// file each, and one that says both.
    fn open_requests(common: usize) -> Vec<CodeSymbol> {
        let mut symbols = vec![symbol("openRequest", "pull.ts", "")];
        for i in 0..common {
            symbols.push(symbol("open", &format!("o{i}.ts"), ""));
            symbols.push(symbol("request", &format!("r{i}.ts"), ""));
        }
        symbols
    }

    #[test]
    fn two_common_words_meet_by_chance_and_rare_ones_do_not() {
        let question = "open the pull request";
        let few = fit_in(&open_requests(3), question);
        let many = fit_in(&open_requests(300), question);
        assert!(few.evidence > many.evidence, "{few:?} {many:?}");
        // As much of the question is said, but among many symbols that say
        // half of it.
        let mut symbols = open_requests(300);
        for i in 0..5 {
            symbols.push(symbol("escapeQuotes", "escape.ts", ""));
            symbols[600 + i].uid = format!("escape{i}");
        }
        let rare = fit_in(&symbols, "why do we escape quotes twice");
        assert!(rare.evidence > 0.0 && many.evidence < rare.evidence);
    }

    #[test]
    fn a_long_prompt_says_a_few_rare_words_by_chance() {
        let mut symbols = open_requests(300);
        symbols.push(symbol("inviteGuests", "party.ts", ""));
        let short = fit_in(&symbols, "how do we invite guests");
        assert!(short.evidence > 4.0, "{short:?}");
        let story: String = (0..40).map(|i| format!("word{} ", "x".repeat(i))).collect();
        let long = fit_in(&symbols, &format!("{story} invite guests"));
        assert!(long.evidence < 1.0, "{long:?}");
        assert_eq!(long.words, 2);
    }

    #[test]
    fn what_a_project_has_is_in_one_place() {
        let mut symbols: Vec<CodeSymbol> = ["get", "set", "delete", "expire", "clear", "size"]
            .iter()
            .map(|name| symbol(&format!("Cookies.{name}"), "cookies.ts", ""))
            .collect();
        symbols.push(symbol("cookieBanner", "banner.ts", ""));
        assert!(fit_in(&symbols, "how do cookies work").in_one_file > 0.8);
        // All that fit as well as the tenth count, whatever their order.
        let scattered: Vec<CodeSymbol> = (0..40)
            .map(|i| symbol("open", &format!("file{}.ts", i / 8), ""))
            .collect();
        let fit = fit_in(&scattered, "how does open work");
        assert!((fit.in_one_file - 0.2).abs() < 1e-9, "{fit:?}");
    }

    #[test]
    fn tests_count_only_when_the_question_is_about_tests() {
        let mut test = symbol("test_session_expires", "tests/test_session.py", "");
        test.metadata = Some(r#"{"test":true}"#.to_string());
        let symbols = [test, symbol("render", "ui/page.py", "")];
        assert_eq!(fit_in(&symbols, "how does a session expire").words, 0);
        assert!(fit_in(&symbols, "which test covers an expired session").words > 1);
    }
}
