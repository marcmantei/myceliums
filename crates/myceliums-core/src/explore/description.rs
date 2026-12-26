//! What symbols say about themselves: how much of a question the name, the
//! path and the doc comment of each symbol say.
//!
//! The keyword search reads a symbol as one text, in which its name counts as
//! much as any word of its body, and it does not read doc comments. A
//! function called what the question asks for is what the question is about,
//! and doc comments are the prose the question's words come from.

use std::borrow::Cow;

use myceliums_storage::CodeSymbol;
use serde::Deserialize;

use super::question::Question;
use crate::navigation::is_navigable;
use crate::search_threads;

/// A question word in the name counts 1, in the doc comment or the path this
/// much.
const IN_DOC: f64 = 0.7;
const IN_PATH: f64 = 0.5;
/// A doc comment is read this far.
const DOC_CHARS: usize = 600;

/// How much of a question the symbols of an index say.
pub(super) struct Described {
    /// The share of the question that each symbol's own description says,
    /// from 0 to 1: a word that few symbols mention counts more. 0 for
    /// anything but functions and types.
    pub(super) shares: Vec<f64>,
    /// How many words of the question that are.
    pub(super) words: Vec<usize>,
    /// What saying all of it counts: the rarity of its words, added up.
    pub(super) whole: f64,
    /// The functions and types of the index.
    pub(super) candidates: usize,
}

pub(super) fn described(symbols: &[CodeSymbol], question: &Question) -> Described {
    let terms = question.terms.len();
    let mentions = search_threads::map_init(symbols, PathMentions::default, |path, symbol| {
        is_navigable(&symbol.kind).then(|| mentions(symbol, question, path))
    });
    let described = mentions.iter().flatten();
    let candidates = described.clone().count();
    let symbols_total = candidates as f64;
    let rarity: Vec<f64> = (0..terms)
        .map(|word| {
            let mentioning = described.clone().filter(|m| m[word] > 0.0).count() as f64;
            ((symbols_total - mentioning + 0.5) / (mentioning + 0.5) + 1.0).ln()
        })
        .collect();
    let whole: f64 = rarity.iter().sum();
    let words = mentions
        .iter()
        .map(|mentions| {
            mentions
                .iter()
                .flatten()
                .filter(|said| **said > 0.0)
                .count()
        })
        .collect();
    let shares = mentions
        .iter()
        .map(|mentions| match mentions {
            Some(mentions) if whole > 0.0 => {
                let said: f64 = mentions.iter().zip(&rarity).map(|(m, r)| m * r).sum();
                said / whole
            }
            _ => 0.0,
        })
        .collect();
    Described {
        shares,
        words,
        whole,
        candidates,
    }
}

/// What the path of the last symbol read says: the symbols of a file follow
/// each other.
#[derive(Default)]
struct PathMentions<'a> {
    path: &'a str,
    mentions: Vec<f64>,
}

/// Per word of the question: how prominently `symbol` mentions it.
fn mentions<'a>(
    symbol: &'a CodeSymbol,
    question: &Question,
    path: &mut PathMentions<'a>,
) -> Vec<f64> {
    if path.path != symbol.file_path || path.mentions.is_empty() {
        path.path = &symbol.file_path;
        path.mentions = vec![0.0; question.terms.len()];
        question.mark_said(path.path, IN_PATH, &mut path.mentions);
    }
    let mut mentions = path.mentions.clone();
    if let Some(doc) = doc_comment(symbol) {
        question.mark_said(&doc, IN_DOC, &mut mentions);
    }
    question.mark_said(&symbol.qualified_name, 1.0, &mut mentions);
    mentions
}

/// The beginning of the comment that documents `symbol`: the one above it, or
/// the docstring in a Python body.
fn doc_comment(symbol: &CodeSymbol) -> Option<Cow<'_, str>> {
    if symbol.file_path.ends_with(".py") {
        return docstring(&symbol.content).map(Cow::Borrowed);
    }
    /// Only the comment; serde skips every other field without building it.
    #[derive(Deserialize)]
    struct Documented<'a> {
        #[serde(borrow)]
        doc: Option<Cow<'a, str>>,
    }
    let metadata = symbol.metadata.as_deref()?;
    if !metadata.contains("\"doc\"") {
        return None;
    }
    let documented: Documented = serde_json::from_str(metadata).ok()?;
    Some(match documented.doc? {
        Cow::Borrowed(doc) => Cow::Borrowed(crate::text::prefix_chars(doc, DOC_CHARS)),
        Cow::Owned(doc) => Cow::Owned(crate::text::prefix_chars(&doc, DOC_CHARS).to_string()),
    })
}

/// The docstring of a Python definition: the string its body starts with.
fn docstring(definition: &str) -> Option<&str> {
    let (quote, at) = ["\"\"\"", "'''"]
        .into_iter()
        .filter_map(|quote| Some((quote, definition.find(quote)?)))
        .min_by_key(|(_, at)| *at)?;
    let starts_the_body = definition[..at].trim_end().ends_with([':', 'r', 'R']);
    if !starts_the_body {
        return None;
    }
    let text = &definition[at + quote.len()..];
    let text = &text[..text.find(quote).unwrap_or(text.len())];
    Some(crate::text::prefix_chars(text, DOC_CHARS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explore::test_index::symbol;

    #[test]
    fn a_name_says_more_than_a_doc_comment_and_that_more_than_a_path() {
        let mut documented = symbol("documented", "src/b.ts", "");
        documented.metadata = Some(r#"{"doc":"Expires a session."}"#.to_string());
        let symbols = [
            symbol("expireSession", "src/a.ts", ""),
            documented,
            symbol("run", "src/session/expire.ts", ""),
            symbol("other", "src/c.ts", "expire session"),
        ];
        let scores = described(&symbols, &Question::new("how do sessions expire?")).shares;
        assert!(scores[0] > scores[1], "{scores:?}");
        assert!(scores[1] > scores[2], "{scores:?}");
        assert!(scores[2] > 0.0, "{scores:?}");
        assert_eq!(scores[3], 0.0, "the body is the search's to read");
    }

    #[test]
    fn a_rare_word_counts_more() {
        let symbols = [
            symbol("requestHooks", "src/a.ts", ""),
            symbol("requestUrl", "src/a.ts", ""),
            symbol("requestBody", "src/a.ts", ""),
            symbol("callHooks", "src/a.ts", ""),
            symbol("x", "src/a.ts", ""),
        ];
        let scores = described(&symbols, &Question::new("request hooks")).shares;
        assert!(scores[3] > scores[1], "{scores:?}");
    }

    #[test]
    fn docstrings_are_the_first_string_of_a_body() {
        let text = |definition| docstring(definition);
        assert_eq!(
            text("def f(a: int) -> str:\n    \"\"\"Pops it.\n\n    More.\"\"\"\n    return x"),
            Some("Pops it.\n\n    More.")
        );
        assert_eq!(text("class A:\n    r'''Raw.'''\n    x = 1"), Some("Raw."));
        assert_eq!(text("def f():\n    sql = \"\"\"SELECT\"\"\""), None);
        assert_eq!(text("def f():\n    return 1"), None);
    }
}
