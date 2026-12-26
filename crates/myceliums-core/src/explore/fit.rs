//! Whether an index has anything to say about a question.

use super::call_graph::CallGraph;
use super::description::{described, words_said};
use super::question::Question;
use super::relevance::named_symbols;

/// How well an index fits a question.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    /// Whether the question names a symbol or a file of the index.
    pub named: bool,
    /// The share of the question's words that one symbol says in its name,
    /// path or doc comment, from 0 to 1. A word that few symbols say counts
    /// more, one that none says most.
    pub share: f64,
    /// How many of the question's words that symbol says.
    pub words: usize,
}

impl Fit {
    pub(super) fn new(graph: &CallGraph, question: &Question) -> Self {
        let named = !named_symbols(graph.symbols, question).is_empty();
        let described = described(graph.symbols, question);
        let best = described
            .iter()
            .zip(graph.symbols)
            .max_by(|a, b| a.0.total_cmp(b.0))
            .filter(|(share, _)| **share > 0.0);
        match best {
            Some((share, symbol)) if !question.only_asks => Self {
                named,
                share: *share,
                words: words_said(symbol, question),
            },
            _ => Self {
                named,
                share: 0.0,
                words: 0,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explore::test_index::symbol;

    fn fit(question: &str) -> Fit {
        let symbols = [
            symbol("SessionStore.expire", "auth/session.ts", ""),
            symbol("Session.renew", "auth/session.ts", ""),
            symbol("render", "ui/page.ts", ""),
        ];
        let graph = CallGraph::new(&symbols, &[]);
        Fit::new(&graph, &Question::new(question))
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
            let fit = fit(question);
            assert_eq!((fit.named, fit.share, fit.words), (false, 0.0, 0));
        }
    }

    #[test]
    fn a_name_of_the_index_is_told_apart_from_other_names() {
        assert!(fit("fix `SessionStore.expire`").named);
        assert!(fit("clean up auth/session.ts").named);
        assert!(!fit("fix `InvoiceStore.expire`").named);
    }
}
