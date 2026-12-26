//! BM25-inspired text search over code symbols.
//!
//! Provides a simple, dependency-free keyword search that scores symbols by
//! name, signature, content, and metadata using TF-IDF with BM25
//! normalization. Text is tokenized on word boundaries **and** identifier
//! boundaries (`snake_case`/`camelCase`) via [`crate::tokenize`], so term
//! frequency and document length are token-exact: `"cat"` no longer matches
//! `concatenate`, and `"user name"` matches `get_user_name`.
//!
//! [`KeywordRanking`] is the search itself. It reads the whole repository per
//! query, so it only counts the query's terms and borrows every match;
//! [`search_symbols`] and its variants copy the symbols it found.

use crate::demotion::TestPolicy;
use crate::search_threads;
use crate::tokenize::{tokenize, words};
use myceliums_storage::CodeSymbol;
use rustc_hash::FxHashMap;
use serde::Serialize;

/// Per-term scoring breakdown for explain mode.
#[derive(Debug, Clone, Serialize)]
pub struct TermScore {
    /// The query term.
    pub term: String,
    /// Raw term frequency (token-exact count) in the document.
    pub tf: f64,
    /// Inverse document frequency across all symbols.
    pub idf: f64,
    /// BM25-normalized term frequency.
    pub tf_norm: f64,
    /// This term's contribution to the total score (`idf * tf_norm`).
    pub contribution: f64,
    /// Which fields the term was found in (`"name"`, `"signature"`, `"content"`).
    pub matched_in: Vec<String>,
}

/// Explain trace for a single search result.
#[derive(Debug, Clone, Serialize)]
pub struct SearchExplain {
    /// Per-term breakdown of how the score was computed.
    pub term_scores: Vec<TermScore>,
    /// Document length in tokens (name + signature + content + metadata).
    pub doc_len: f64,
    /// Average document length in tokens across all symbols.
    pub avg_doc_len: f64,
}

/// A single search result with its relevance score.
pub struct SearchResult {
    /// The matched code symbol.
    pub symbol: CodeSymbol,
    /// BM25 relevance score (higher is more relevant).
    pub score: f64,
    /// Optional scoring breakdown (populated when using [`search_symbols_explain`]).
    pub explain: Option<SearchExplain>,
}

/// Simple BM25-inspired text search over symbols.
/// Uses name, signature, and content fields.
///
/// Copies every match; use [`KeywordRanking`] to read the first few.
pub fn search_symbols(symbols: &[CodeSymbol], query: &str) -> Vec<SearchResult> {
    KeywordRanking::new(symbols, query).copied(false)
}

/// BM25 search with explain traces showing per-term scoring breakdown.
pub fn search_symbols_explain(symbols: &[CodeSymbol], query: &str) -> Vec<SearchResult> {
    KeywordRanking::new(symbols, query).copied(true)
}

/// BM25 search reordered by `tests` — test code ranked below product code
/// by default ([`TestPolicy`], #146). This is the ranking `myc search` and
/// keyword search return; [`search_symbols`] is the raw BM25 order, which
/// hybrid search fuses before reordering the fused list.
pub fn search_symbols_ranked(
    symbols: &[CodeSymbol],
    query: &str,
    explain: bool,
    tests: &TestPolicy,
) -> Vec<SearchResult> {
    KeywordRanking::new(symbols, query)
        .reordered(tests)
        .copied(explain)
}

/// One match of a [`KeywordRanking`].
#[derive(Debug, Clone, Copy)]
pub struct KeywordMatch<'a> {
    /// The matched symbol.
    pub symbol: &'a CodeSymbol,
    /// BM25 relevance score (higher is more relevant).
    pub score: f64,
}

/// The symbols that match a query's words, best first, borrowed from the
/// searched slice.
///
/// ```
/// use myceliums_core::{KeywordRanking, TestPolicy};
/// # let symbols: Vec<myceliums_storage::CodeSymbol> = Vec::new();
/// let ranking = KeywordRanking::new(&symbols, "parse user").reordered(&TestPolicy::default());
/// for hit in ranking.matches().iter().take(10) {
///     println!("{} {:.2}", hit.symbol.qualified_name, hit.score);
/// }
/// ```
#[derive(Debug, Clone)]
pub struct KeywordRanking<'a> {
    query: QueryWords,
    bm25: Bm25,
    matches: Vec<KeywordMatch<'a>>,
}

impl<'a> KeywordRanking<'a> {
    /// Ranks `symbols` by the words of `query`; empty for a query without any.
    pub fn new(symbols: &'a [CodeSymbol], query: &str) -> Self {
        let query = QueryWords::of(query);
        if query.words.is_empty() {
            return Self {
                query,
                bm25: Bm25::default(),
                matches: Vec::new(),
            };
        }
        let counter = TermCounter::new(&query.terms);
        let counts = search_threads::map_init(symbols, String::new, |lowered, symbol| {
            counter.count(symbol, lowered)
        });
        let bm25 = Bm25::new(&counts, query.terms.len());

        let mut occurrences = vec![0; query.terms.len()];
        let mut matches: Vec<KeywordMatch> = symbols
            .iter()
            .zip(&counts)
            .filter(|(_, counts)| !counts.terms.is_empty())
            .map(|(symbol, counts)| KeywordMatch {
                symbol,
                score: bm25.score(&query, counts, &mut occurrences),
            })
            .filter(|hit| hit.score > 0.0)
            .collect();
        // Stable: equal scores keep the order of `symbols`.
        matches.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        Self {
            query,
            bm25,
            matches,
        }
    }

    /// The same matches with test code placed by `tests` (#146).
    pub fn reordered(mut self, tests: &TestPolicy) -> Self {
        self.matches = tests.apply(self.matches, |hit| tests.demoted_class(hit.symbol));
        self
    }

    /// The matches, best first.
    pub fn matches(&self) -> &[KeywordMatch<'a>] {
        &self.matches
    }

    /// How `symbol`'s score came about.
    pub fn explain(&self, symbol: &CodeSymbol) -> SearchExplain {
        let counts = TermCounter::new(&self.query.terms).count(symbol, &mut String::new());
        let fields = SearchedFields::of(symbol);
        let term_scores = self
            .query
            .words
            .iter()
            .filter_map(|&term| {
                let tf = f64::from(counts.of(term)?);
                let idf = self.bm25.idf(term);
                let tf_norm = self.bm25.tf_norm(tf, counts.words);
                let word = &self.query.terms[term];
                Some(TermScore {
                    term: word.clone(),
                    tf,
                    idf,
                    tf_norm,
                    contribution: idf * tf_norm,
                    matched_in: fields.containing(word),
                })
            })
            .collect();
        SearchExplain {
            term_scores,
            doc_len: f64::from(counts.words),
            avg_doc_len: self.bm25.avg_len,
        }
    }

    /// Every match with its own copy of the symbol.
    fn copied(&self, explain: bool) -> Vec<SearchResult> {
        self.matches
            .iter()
            .map(|hit| SearchResult {
                symbol: hit.symbol.clone(),
                score: hit.score,
                explain: explain.then(|| self.explain(hit.symbol)),
            })
            .collect()
    }
}

/// A keyword ranking over the symbols of several repositories, added one after
/// the other, so that only one of them has to be in memory.
///
/// How rare a word is counts for all of them together. Ranked on its own, a
/// repository about cookies would find the word "cookie" common, and its
/// symbols would score lower than one that mentions a cookie once.
#[derive(Debug, Clone)]
pub struct PooledRanking {
    query: QueryWords,
    depth: usize,
    docs: f64,
    words: f64,
    doc_freq: Vec<f64>,
    candidates: Vec<(usize, CodeSymbol, TermCounts)>,
}

impl PooledRanking {
    /// A ranking for `query` that keeps the best `depth` symbols of every
    /// repository.
    pub fn new(query: &str, depth: usize) -> Self {
        let query = QueryWords::of(query);
        Self {
            depth,
            docs: 0.0,
            words: 0.0,
            doc_freq: vec![0.0; query.terms.len()],
            candidates: Vec::new(),
            query,
        }
    }

    /// Adds the `symbols` of the repository the caller knows as `repo`.
    pub fn add(&mut self, repo: usize, symbols: &[CodeSymbol]) {
        if self.query.words.is_empty() {
            return;
        }
        let counter = TermCounter::new(&self.query.terms);
        let counts = search_threads::map_init(symbols, String::new, |lowered, symbol| {
            counter.count(symbol, lowered)
        });
        let bm25 = Bm25::new(&counts, self.query.terms.len());
        self.docs += bm25.docs;
        self.words += bm25.docs * bm25.avg_len;
        for (all, here) in self.doc_freq.iter_mut().zip(&bm25.doc_freq) {
            *all += here;
        }
        let mut occurrences = vec![0; self.query.terms.len()];
        let mut best: Vec<(f64, usize)> = counts
            .iter()
            .enumerate()
            .filter(|(_, counts)| !counts.terms.is_empty())
            .map(|(i, counts)| (bm25.score(&self.query, counts, &mut occurrences), i))
            .collect();
        best.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        self.candidates.extend(
            best.into_iter()
                .take(self.depth)
                .map(|(_, i)| (repo, symbols[i].clone(), counts[i].clone())),
        );
    }

    /// The best symbols of all repositories, each with its repository and its
    /// score, the best first.
    pub fn ranked(self) -> Vec<(usize, CodeSymbol, f64)> {
        let bm25 = Bm25 {
            docs: self.docs,
            avg_len: self.words / self.docs.max(1.0),
            doc_freq: self.doc_freq,
        };
        let mut occurrences = vec![0; self.query.terms.len()];
        let mut ranked: Vec<(usize, CodeSymbol, f64)> = self
            .candidates
            .into_iter()
            .map(|(repo, symbol, counts)| {
                let score = bm25.score(&self.query, &counts, &mut occurrences);
                (repo, symbol, score)
            })
            .collect();
        ranked.sort_by(|a, b| b.2.total_cmp(&a.2));
        ranked
    }
}

/// The words of a query. A word that is repeated scores each time, but is
/// counted once.
#[derive(Debug, Clone)]
struct QueryWords {
    /// The distinct words.
    terms: Vec<String>,
    /// Every word in order, as a position in `terms`.
    words: Vec<usize>,
}

impl QueryWords {
    fn of(query: &str) -> Self {
        let mut position = FxHashMap::default();
        let mut terms = Vec::new();
        let words = tokenize(query)
            .into_iter()
            .map(|word| {
                *position.entry(word).or_insert_with_key(|word| {
                    terms.push(word.clone());
                    terms.len() - 1
                })
            })
            .collect();
        Self { terms, words }
    }
}

/// BM25 over one corpus and one query, with the usual `k1` and `b`.
#[derive(Debug, Clone, Default)]
struct Bm25 {
    /// Number of documents.
    docs: f64,
    /// Average document length in words.
    avg_len: f64,
    /// Per distinct query term: how many documents hold it.
    doc_freq: Vec<f64>,
}

impl Bm25 {
    const K1: f64 = 1.2;
    const B: f64 = 0.75;

    fn new(counts: &[TermCounts], terms: usize) -> Self {
        let mut doc_freq = vec![0.0; terms];
        for (term, _) in counts.iter().flat_map(|c| &c.terms) {
            doc_freq[*term] += 1.0;
        }
        Self {
            docs: counts.len() as f64,
            avg_len: counts.iter().map(|c| f64::from(c.words)).sum::<f64>()
                / counts.len().max(1) as f64,
            doc_freq,
        }
    }

    fn idf(&self, term: usize) -> f64 {
        let df = self.doc_freq[term];
        ((self.docs - df + 0.5) / (df + 0.5) + 1.0).ln()
    }

    fn tf_norm(&self, tf: f64, words: u32) -> f64 {
        (tf * (Self::K1 + 1.0))
            / (tf + Self::K1 * (1.0 - Self::B + Self::B * f64::from(words) / self.avg_len))
    }

    /// `occurrences` holds a zero per distinct term, before and after.
    fn score(&self, query: &QueryWords, counts: &TermCounts, occurrences: &mut [u32]) -> f64 {
        for &(term, count) in &counts.terms {
            occurrences[term] = count;
        }
        let mut score = 0.0;
        for &term in &query.words {
            if occurrences[term] > 0 {
                let tf = f64::from(occurrences[term]);
                score += self.idf(term) * self.tf_norm(tf, counts.words);
            }
        }
        for (term, _) in &counts.terms {
            occurrences[*term] = 0;
        }
        score
    }
}

/// How often the query's terms occur in one symbol.
#[derive(Debug, Clone)]
struct TermCounts {
    /// Length of the symbol's text in words.
    words: u32,
    /// The terms that occur and how often. Holding only these bounds the
    /// memory by the index, however long the query is.
    terms: Vec<(usize, u32)>,
}

impl TermCounts {
    /// Occurrences of `term`; `None` when there are none.
    fn of(&self, term: usize) -> Option<u32> {
        let found = self.terms.iter().find(|(found, _)| *found == term);
        found.map(|(_, count)| *count)
    }
}

/// Counts a query's terms in symbols.
struct TermCounter<'q> {
    position: FxHashMap<&'q str, usize>,
    /// Whether some term starts with this byte: rules out most words of a
    /// symbol before they are looked up.
    starts: [bool; 256],
}

impl<'q> TermCounter<'q> {
    fn new(terms: &'q [String]) -> Self {
        let mut starts = [false; 256];
        for byte in terms.iter().filter_map(|t| t.as_bytes().first()) {
            starts[*byte as usize] = true;
        }
        Self {
            position: terms
                .iter()
                .enumerate()
                .map(|(i, term)| (term.as_str(), i))
                .collect(),
            starts,
        }
    }

    /// `lowered` is a buffer to reuse between symbols.
    fn count(&self, symbol: &CodeSymbol, lowered: &mut String) -> TermCounts {
        let fields = SearchedFields::of(symbol);
        let mut counts = TermCounts {
            words: 0,
            terms: Vec::new(),
        };
        for word in fields.texts().into_iter().flat_map(words) {
            counts.words += 1;
            let Some(term) = self.term(word, lowered) else {
                continue;
            };
            match counts.terms.iter_mut().find(|(found, _)| *found == term) {
                Some((_, count)) => *count += 1,
                None => counts.terms.push((term, 1)),
            }
        }
        counts
    }

    /// Which term `word` is.
    fn term(&self, word: &str, lowered: &mut String) -> Option<usize> {
        if word.is_ascii() {
            if !self.starts[word.as_bytes()[0].to_ascii_lowercase() as usize] {
                return None;
            }
            lowered.clear();
            lowered.push_str(word);
            lowered.make_ascii_lowercase();
        } else {
            // Lowercasing can change the bytes and the length of the word:
            // the Kelvin sign becomes an ASCII `k`.
            *lowered = word.to_lowercase();
        }
        self.position.get(lowered.as_str()).copied()
    }
}

/// The texts of a symbol the search reads.
struct SearchedFields<'a> {
    name: &'a str,
    signature: &'a str,
    content: &'a str,
    metadata: String,
}

impl<'a> SearchedFields<'a> {
    fn of(symbol: &'a CodeSymbol) -> Self {
        Self {
            name: &symbol.name,
            signature: &symbol.signature,
            content: &symbol.content,
            metadata: metadata_text(symbol),
        }
    }

    fn texts(&self) -> [&str; 4] {
        [self.name, self.signature, self.content, &self.metadata]
    }

    /// The names of the fields that contain `term` (a [`tokenize`] token).
    fn containing(&self, term: &str) -> Vec<String> {
        ["name", "signature", "content", "metadata"]
            .into_iter()
            .zip(self.texts())
            .filter(|(_, text)| words(text).any(|word| word.to_lowercase() == term))
            .map(|(field, _)| field.to_string())
            .collect()
    }
}

/// Extract searchable text from symbol metadata (decorators, return type, etc.).
fn metadata_text(sym: &CodeSymbol) -> String {
    let Some(ref json_str) = sym.metadata else {
        return String::new();
    };
    // Parse the JSON metadata and extract searchable fields
    let Ok(meta) = serde_json::from_str::<serde_json::Value>(json_str) else {
        return String::new();
    };
    let mut parts = Vec::new();
    if let Some(decorators) = meta.get("decorators").and_then(|v| v.as_array()) {
        for d in decorators {
            if let Some(s) = d.as_str() {
                parts.push(s.to_string());
            }
        }
    }
    if let Some(rt) = meta.get("return_type").and_then(|v| v.as_str()) {
        parts.push(rt.to_string());
    }
    if let Some(supers) = meta.get("superclasses").and_then(|v| v.as_array()) {
        for s in supers {
            if let Some(name) = s.as_str() {
                parts.push(name.to_string());
            }
        }
    }
    if let Some(vis) = meta.get("visibility").and_then(|v| v.as_str()) {
        parts.push(vis.to_string());
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use myceliums_storage::SymbolKind;

    fn symbol(name: &str, signature: &str, content: &str) -> CodeSymbol {
        CodeSymbol {
            uid: format!("uid-{name}"),
            name: name.to_string(),
            qualified_name: name.to_string(),
            kind: SymbolKind::Function,
            file_path: "src/lib.rs".to_string(),
            start_line: 1,
            end_line: 2,
            signature: signature.to_string(),
            content: content.to_string(),
            repo_id: "repo-1".to_string(),
            metadata: None,
        }
    }

    fn names(results: &[SearchResult]) -> Vec<&str> {
        results.iter().map(|r| r.symbol.name.as_str()).collect()
    }

    #[test]
    fn cat_does_not_match_concatenate() {
        // Substring matching would score `concatenate`; token-exact must not.
        let symbols = vec![
            symbol("concatenate", "fn concatenate(a, b)", "join two strings"),
            symbol("feed_cat", "fn feed_cat()", "give the cat food"),
        ];
        let results = search_symbols(&symbols, "cat");
        assert_eq!(
            names(&results),
            vec!["feed_cat"],
            "`cat` must match only the symbol with a whole `cat` token"
        );
    }

    #[test]
    fn user_name_matches_get_user_name() {
        // Identifier splitting lets a natural-language query hit an identifier.
        let symbols = vec![
            symbol(
                "get_user_name",
                "fn get_user_name() -> String",
                "self.name.clone()",
            ),
            symbol("compute_hash", "fn compute_hash() -> u64", "hash the bytes"),
        ];
        let results = search_symbols(&symbols, "user name");
        assert!(
            !results.is_empty(),
            "`user name` should match `get_user_name`"
        );
        assert_eq!(results[0].symbol.name, "get_user_name");
    }

    #[test]
    fn camel_case_query_matches_snake_case_symbol() {
        let symbols = vec![
            symbol("get_user_name", "fn get_user_name()", ""),
            symbol("noise", "fn noise()", "unrelated"),
        ];
        // Query tokens split the same way regardless of the caller's casing.
        let results = search_symbols(&symbols, "getUserName");
        assert_eq!(results[0].symbol.name, "get_user_name");
    }

    #[test]
    fn empty_query_returns_nothing() {
        let symbols = vec![symbol("foo", "fn foo()", "bar")];
        assert!(search_symbols(&symbols, "").is_empty());
        assert!(search_symbols(&symbols, "   ").is_empty());
    }

    #[test]
    fn explain_reports_token_tf_and_fields() {
        let symbols = vec![symbol(
            "parse_user",
            "fn parse_user(user: User)",
            "parse the user record",
        )];
        let results = search_symbols_explain(&symbols, "user");
        let explain = results[0].explain.as_ref().expect("explain trace");
        let term = &explain.term_scores[0];
        assert_eq!(term.term, "user");
        // Token-exact TF counts every occurrence across all fields:
        //   name       `parse_user`               -> user x1
        //   signature  `fn parse_user(user: User)` -> user x3 (parse_user, user, User)
        //   content    `parse the user record`     -> user x1
        // Total tf == 5. Substring matching would have conflated these; the
        // point of this test is that identifier splitting counts each token.
        assert_eq!(term.tf, 5.0);
        assert!(term.matched_in.contains(&"name".to_string()));
        assert!(term.matched_in.contains(&"signature".to_string()));
        assert!(term.matched_in.contains(&"content".to_string()));
    }

    #[test]
    fn a_ranking_borrows_its_matches_and_places_tests() {
        let mut test = symbol("user_test", "fn user_test()", "user user user");
        test.metadata = Some(r#"{"test":true}"#.to_string());
        let symbols = vec![test, symbol("user", "fn user()", "")];
        let ranking = KeywordRanking::new(&symbols, "user");
        let order = |r: &KeywordRanking| -> Vec<String> {
            r.matches()
                .iter()
                .map(|hit| hit.symbol.name.clone())
                .collect()
        };
        assert!(std::ptr::eq(
            ranking.matches()[0].symbol,
            symbols
                .iter()
                .find(|s| s.name == ranking.matches()[0].symbol.name)
                .unwrap()
        ));
        let demoted = ranking.clone().reordered(&TestPolicy::default());
        assert_eq!(demoted.matches().len(), ranking.matches().len());
        assert_eq!(order(&demoted), ["user", "user_test"]);
        assert!(KeywordRanking::new(&symbols, " .,; ").matches().is_empty());
    }

    /// The search before [`KeywordRanking`]: a map of token counts and a set
    /// of tokens per field, built for every symbol on every query. Kept as
    /// the specification of scores, order and explain traces.
    fn search_by_token_maps(symbols: &[CodeSymbol], query: &str) -> Vec<SearchResult> {
        use std::collections::{HashMap, HashSet};
        struct Doc {
            counts: HashMap<String, u32>,
            length: f64,
            fields: Vec<(&'static str, HashSet<String>)>,
        }
        let query_terms = tokenize(query);
        if query_terms.is_empty() {
            return vec![];
        }
        let docs: Vec<Doc> = symbols
            .iter()
            .map(|sym| {
                let fields = [
                    ("name", tokenize(&sym.name)),
                    ("signature", tokenize(&sym.signature)),
                    ("content", tokenize(&sym.content)),
                    ("metadata", tokenize(&metadata_text(sym))),
                ];
                let mut counts = HashMap::new();
                let mut length = 0u32;
                for token in fields.iter().flat_map(|(_, tokens)| tokens) {
                    *counts.entry(token.clone()).or_insert(0) += 1;
                    length += 1;
                }
                Doc {
                    counts,
                    length: length as f64,
                    fields: fields
                        .into_iter()
                        .map(|(field, tokens)| (field, tokens.into_iter().collect()))
                        .collect(),
                }
            })
            .collect();
        let avg_len: f64 = docs.iter().map(|d| d.length).sum::<f64>() / docs.len().max(1) as f64;
        let k1 = 1.2;
        let b = 0.75;
        let n = symbols.len() as f64;
        let mut results: Vec<SearchResult> = symbols
            .iter()
            .zip(&docs)
            .filter_map(|(sym, doc)| {
                let dl = doc.length;
                let mut score = 0.0;
                let mut term_scores = Vec::new();
                for term in &query_terms {
                    let tf = doc.counts.get(term).copied().unwrap_or(0) as f64;
                    if tf == 0.0 {
                        continue;
                    }
                    let df = docs.iter().filter(|d| d.counts.contains_key(term)).count() as f64;
                    let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln();
                    let tf_norm = (tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b + b * dl / avg_len));
                    let contribution = idf * tf_norm;
                    score += contribution;
                    term_scores.push(TermScore {
                        term: term.clone(),
                        tf,
                        idf,
                        tf_norm,
                        contribution,
                        matched_in: doc
                            .fields
                            .iter()
                            .filter(|(_, tokens)| tokens.contains(term))
                            .map(|(field, _)| field.to_string())
                            .collect(),
                    });
                }
                (score > 0.0).then(|| SearchResult {
                    symbol: sym.clone(),
                    score,
                    explain: Some(SearchExplain {
                        term_scores,
                        doc_len: dl,
                        avg_doc_len: avg_len,
                    }),
                })
            })
            .collect();
        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        results
    }

    /// Everything a result says, floats by their bits.
    fn trace(results: Vec<SearchResult>) -> Vec<String> {
        results
            .iter()
            .map(|r| {
                let explain = serde_json::to_string(&r.explain).unwrap();
                format!("{} {:x} {explain}", r.symbol.uid, r.score.to_bits())
            })
            .collect()
    }

    proptest::proptest! {
        /// Same matches, same order (ties included), same scores to the last
        /// bit, same explain traces as the search it replaced.
        #[test]
        fn ranks_like_the_search_by_token_maps(
            texts in proptest::collection::vec(
                (
                    "(get|user|Name|HTTP|parse|É|ß|2)(_|)(User|name|\u{212A}|x|)",
                    "[a-cA-C_ (),.é2]{0,20}",
                    "((user|getUser|name|HTTPServer|ÉTAT|\u{212A}elvin|İx|x2)[ .(_]){0,8}",
                    proptest::option::of("(user|Name|public)"),
                ),
                0..25,
            ),
            query in "((user|get_user|Name|http|état|k|\u{212A}|kelvin|İx|x2|zzz)[ .]){0,8}",
        ) {
            let symbols: Vec<CodeSymbol> = texts
                .into_iter()
                .enumerate()
                .map(|(i, (name, signature, content, decorator))| CodeSymbol {
                    uid: format!("uid-{i}"),
                    metadata: decorator
                        .map(|d| format!(r#"{{"decorators":["{d}"],"return_type":"User"}}"#)),
                    ..symbol(&name, &signature, &content)
                })
                .collect();
            proptest::prop_assert_eq!(
                trace(search_symbols_explain(&symbols, &query)),
                trace(search_by_token_maps(&symbols, &query))
            );
        }
    }

    /// U+212A, the Kelvin sign, is the one non-ASCII character that becomes an
    /// ASCII letter in lowercase.
    #[test]
    fn a_kelvin_sign_is_a_k() {
        let symbols = vec![
            symbol("to_kelvin", "", ""),
            symbol("to_\u{212A}elvin", "", ""),
        ];
        for query in ["kelvin", "\u{212A}ELVIN"] {
            assert_eq!(search_symbols(&symbols, query).len(), 2, "{query}");
        }
    }

    #[test]
    fn a_repeated_word_scores_each_time_and_is_counted_once() {
        let symbols = vec![symbol("user", "", ""), symbol("name", "", "")];
        let query = "user ".repeat(5_000);
        let ranking = KeywordRanking::new(&symbols, &query);
        assert_eq!(ranking.query.terms, ["user"]);
        let once = KeywordRanking::new(&symbols, "user").matches()[0].score;
        let hits = ranking.matches();
        assert_eq!(hits.len(), 1);
        assert!((hits[0].score - 5_000.0 * once).abs() < 1e-6 * hits[0].score);
        assert_eq!(ranking.explain(&symbols[0]).term_scores.len(), 5_000);
    }

    #[test]
    fn a_word_is_as_rare_as_it_is_in_all_repositories_together() {
        // Half of the first repository is about cookies, the second mentions
        // one in a longer text.
        let mut cookies: Vec<CodeSymbol> = (0..20)
            .map(|i| symbol(&format!("route{i}"), "", ""))
            .collect();
        cookies.extend((0..20).map(|i| symbol(&format!("parse{i} cookie"), "", "cookie")));
        let mut shop: Vec<CodeSymbol> = (0..40)
            .map(|i| symbol(&format!("order{i}"), "", ""))
            .collect();
        shop.push(symbol("checkout", "", "sends the order and one cookie"));

        let alone = |symbols: &[CodeSymbol]| search_symbols(symbols, "cookie")[0].score;
        assert!(alone(&shop) > alone(&cookies));
        let mut pool = PooledRanking::new("cookie", 5);
        pool.add(0, &cookies);
        pool.add(1, &shop);
        let ranked = pool.ranked();
        assert_eq!(ranked.len(), 6, "at most five per repository");
        assert_eq!(ranked[0].0, 0);
        assert_eq!((ranked[5].0, ranked[5].1.name.as_str()), (1, "checkout"));
    }

    #[test]
    fn one_repository_ranks_as_it_does_alone() {
        let symbols: Vec<CodeSymbol> = ["get_user", "user_name", "delete_user_by_name", "other"]
            .iter()
            .map(|name| symbol(name, "", "user"))
            .collect();
        let mut pool = PooledRanking::new("user name", 10);
        pool.add(0, &symbols);
        let pooled: Vec<(String, f64)> = pool
            .ranked()
            .into_iter()
            .map(|(_, symbol, score)| (symbol.name, score))
            .collect();
        let alone: Vec<(String, f64)> = search_symbols(&symbols, "user name")
            .into_iter()
            .map(|hit| (hit.symbol.name, hit.score))
            .collect();
        assert_eq!(pooled, alone);
    }

    #[test]
    fn doc_length_is_token_based() {
        // A symbol with many tokens but few characters must not be penalised
        // by character-based length. Two single-token docs have equal length.
        let symbols = vec![symbol("a", "", ""), symbol("b", "", "")];
        let results = search_symbols_explain(&symbols, "a");
        let explain = results[0].explain.as_ref().unwrap();
        assert_eq!(explain.doc_len, 1.0);
        assert_eq!(explain.avg_doc_len, 1.0);
    }
}
