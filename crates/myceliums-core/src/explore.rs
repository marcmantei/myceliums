//! One answer to "how does X work?": the source of the symbols a question is
//! about, how they call each other, and who depends on them (#217).
//!
//! An agent that gets only locations from a search opens the files, looks up
//! the callers and opens those files too. Each of these steps is a model call
//! that reads the whole conversation again, so one larger answer costs less
//! than five small ones.
//!
//! [`Explorer::explore`] goes from the question to the answer in three steps:
//!
//! 1. **Relevance.** It starts at the hits of the searches, at symbols whose
//!    name, path or doc comment says the question's words, and above all at
//!    those the question names. From there it spreads over the call graph.
//! 2. **Source.** The most relevant definitions are quoted from the files as
//!    they are now, until [`ExploreOptions::max_chars`] is reached: short
//!    ones whole, long ones in part. What does not fit is listed.
//! 3. **Connections.** The calls between the symbols shown, their other
//!    callers and tests, and the documents that mention them.

mod call_graph;
mod declaration;
mod description;
mod entry;
mod fit;
mod flow;
mod glossary;
mod prompt;
mod question;
mod relevance;
mod source;
mod working_tree;

use std::fmt::Write as _;
use std::path::Path;

use myceliums_storage::{CodeSymbol, Relationship, RelationshipKind, SymbolKind};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;

use crate::leads_to::How;
use crate::navigation::{is_code_definition, SymbolRef, FILE_KIND};
use crate::parser::classify::is_test_path;
use crate::search_threads;
use crate::text::prefix_chars;
use crate::tokenize::words;
use call_graph::{CallGraph, Link, Node};
use question::{Question, READ_CHARS};
use relevance::Relevance;
use source::{extractors, is_cut, Located, OpenFile, MAX_LINE_CHARS};

pub(crate) use declaration::declaring_line;
pub use fit::Fit;
pub use prompt::Prompt;
pub use source::{Lines, PresentFile, SourceFiles, SourceState};
pub use working_tree::WorkingTree;

/// Limits of an answer.
#[derive(Debug, Clone, Copy)]
pub struct ExploreOptions {
    max_chars: usize,
}

impl ExploreOptions {
    /// Smaller answers hold less than one function.
    pub const MIN_CHARS: usize = 1_600;
    /// Clients cut tool results or move them to a file above this.
    pub const MAX_CHARS: usize = 40_000;
    /// The size of an answer nobody asked for a size of.
    pub const DEFAULT_CHARS: usize = 12_000;

    /// An answer whose text ([`Exploration::render_text`]) has at most
    /// `max_chars` characters, kept between [`MIN_CHARS`](Self::MIN_CHARS)
    /// and [`MAX_CHARS`](Self::MAX_CHARS).
    pub fn with_max_chars(max_chars: usize) -> Self {
        Self {
            max_chars: max_chars.clamp(Self::MIN_CHARS, Self::MAX_CHARS),
        }
    }
}

impl Default for ExploreOptions {
    fn default() -> Self {
        Self::with_max_chars(Self::DEFAULT_CHARS)
    }
}

/// Symbols considered for an answer.
const MAX_CANDIDATES: usize = 40;
/// A symbol with less than this share of the best one's relevance is noise.
const RELEVANCE_FLOOR: f64 = 0.35;
/// So many are considered however little their relevance: when the question
/// fits one function only, what it calls explains it.
const MIN_CANDIDATES: usize = 6;
/// With less room than this left, nothing more is quoted.
const MIN_EXCERPT_CHARS: usize = 300;
/// Of a definition that does not fit any more: its first lines.
const HEAD_LINES: u32 = 12;
/// Symbols whose dependents are listed, and how many of each.
const MAX_DEPENDED_ON: usize = 5;
const MAX_CALLERS: usize = 3;
const MAX_TESTS: usize = 2;
const MAX_DOCUMENTS: usize = 3;

/// The answer to one question.
#[derive(Debug, Clone, Serialize)]
pub struct Exploration {
    /// The question as asked.
    pub question: String,
    /// Whether it is so long that only its beginning and its end were read.
    pub question_cut: bool,
    /// The directory the source was read from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    /// The directory that was analyzed, when that is another checkout: the
    /// calls are the ones found there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analyzed_root: Option<String>,
    /// The calls between the symbols shown, as a tree in reading order.
    pub calls: Vec<CallStep>,
    /// The source, starting with the file of the most relevant symbol.
    pub files: Vec<FileExcerpt>,
    /// Who else depends on the most relevant symbols.
    pub dependents: Vec<Dependents>,
    /// Document sections that mention the symbols shown.
    pub documents: Vec<SymbolRef>,
    /// Relevant symbols whose source did not fit, most relevant first.
    pub not_shown: Vec<SymbolRef>,
    /// Relevant symbols that are gone from their file, or with it.
    pub gone: Vec<SymbolRef>,
    #[serde(skip)]
    max_chars: usize,
}

/// One line of the call tree.
#[derive(Debug, Clone, Serialize)]
pub struct CallStep {
    /// The symbol.
    #[serde(flatten)]
    pub symbol: SymbolRef,
    /// Calls between the root of its tree and it.
    pub depth: usize,
    /// The line that calls it; none for a root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub called_at: Option<u32>,
    /// How that line leads here, when it is no call (#220).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub how: Option<How>,
    /// The method the call names when dynamic dispatch leads here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
    /// The call was matched by name only.
    pub by_name_only: bool,
    /// Its own calls are listed where it first appears.
    pub repeated: bool,
}

/// The quoted parts of one file.
#[derive(Debug, Clone, Serialize)]
pub struct FileExcerpt {
    /// Repository-relative path.
    pub path: String,
    /// Where the lines come from.
    pub source: SourceState,
    /// Whether the parts are the whole file.
    pub whole: bool,
    /// The relevant symbols, in file order.
    pub symbols: Vec<ShownSymbol>,
    /// The quoted lines, in file order.
    pub parts: Vec<Excerpt>,
}

/// A symbol whose source is quoted.
#[derive(Debug, Clone, Serialize)]
pub struct ShownSymbol {
    /// Fully qualified name.
    pub qualified_name: String,
    /// Symbol kind (`Function`, `Method`, ...).
    pub kind: String,
    /// Where it is in the file now.
    pub lines: Lines,
}

/// Consecutive lines of a file.
#[derive(Debug, Clone, Serialize)]
pub struct Excerpt {
    /// Which lines.
    pub lines: Lines,
    /// Their text, each line with its number; a very long line is cut and
    /// ends in `...`.
    pub text: String,
}

/// The direct callers of a symbol whose source is not shown.
#[derive(Debug, Clone, Serialize)]
pub struct Dependents {
    /// The symbol.
    pub symbol: SymbolRef,
    /// Some of the callers in product code, the certain ones first.
    pub callers: Vec<Caller>,
    /// How many there are.
    pub callers_total: usize,
    /// Some of the tests that call it, the certain ones first.
    pub tests: Vec<Caller>,
    /// How many there are.
    pub tests_total: usize,
}

/// A symbol that calls another.
#[derive(Debug, Clone, Serialize)]
pub struct Caller {
    /// The symbol.
    #[serde(flatten)]
    pub symbol: SymbolRef,
    /// The call was matched by name only.
    pub by_name_only: bool,
}

/// What calls or uses a symbol.
enum User<'a> {
    Symbol(&'a Link<'a>),
    /// The code of a file outside every definition, by the line of the use.
    File(&'a str, u32),
}

/// Answers questions about one index.
pub struct Explorer<'a> {
    graph: CallGraph<'a>,
    relationships: &'a [Relationship],
}

impl<'a> Explorer<'a> {
    /// An explorer of the index with these tables.
    pub fn new(symbols: &'a [CodeSymbol], relationships: &'a [Relationship]) -> Self {
        Self {
            graph: CallGraph::new(symbols, relationships),
            relationships,
        }
    }

    /// How well the index fits `question`: whether an answer would be about
    /// what was asked, or only the nearest there is.
    pub fn fit(&self, question: &str) -> Fit {
        Fit::new(&self.graph, &Question::new(question))
    }

    /// Answers `question` from the current text of `files`.
    ///
    /// `nearest` are the symbols nearest to the question in meaning, as a
    /// vector search returns them, nearest first. Without embeddings it is
    /// empty, and keywords alone say where to start.
    pub fn explore(
        &self,
        question: &str,
        nearest: &[(CodeSymbol, f64)],
        files: &dyn SourceFiles,
        options: &ExploreOptions,
    ) -> Exploration {
        let asked = Question::new(question);
        let candidates = self.candidates(&asked, nearest);
        let mut answer = Exploration::empty(question, asked.is_cut, files, options);
        let excerpts = Excerpts::collect(
            self.graph.symbols,
            &candidates,
            &asked,
            files,
            answer.shares().source,
        );
        let now = |nodes: &[Node]| {
            let nodes = nodes.iter();
            nodes
                .map(|&node| self.symbol_now(node, &excerpts))
                .collect()
        };
        answer.calls = self.calls(&excerpts);
        answer.dependents = self.dependents(&excerpts);
        answer.documents = self.documents(&excerpts.shown);
        answer.not_shown = now(&excerpts.not_shown);
        answer.gone = now(&excerpts.gone);
        answer.files = excerpts.into_files();
        answer
    }

    /// The symbols worth quoting, most relevant first: those the question
    /// names, what connects them, then the others.
    fn candidates(&self, question: &Question, nearest: &[(CodeSymbol, f64)]) -> Vec<Node> {
        let found = entry::found(&self.graph, question, nearest);
        let relevance = Relevance::new(&self.graph, question, &found);
        let best = relevance.ranked.first().map_or(0.0, |(_, score)| *score);
        let ranked = relevance
            .ranked
            .iter()
            .enumerate()
            .take_while(|(rank, (_, score))| {
                *rank < MIN_CANDIDATES || *score >= best * RELEVANCE_FLOOR
            })
            .map(|(_, (node, _))| *node);
        let named: Vec<Node> = ranked
            .clone()
            .filter(|node| relevance.named.contains(node))
            .collect();
        let connecting = flow::connecting(&self.graph, &named);
        let mut taken = FxHashSet::default();
        named
            .into_iter()
            .chain(connecting)
            .chain(ranked)
            .filter(|node| taken.insert(*node))
            .take(MAX_CANDIDATES)
            .collect()
    }

    /// The calls between the symbols shown, at their present lines.
    fn calls(&self, excerpts: &Excerpts) -> Vec<CallStep> {
        flow::call_tree(&self.graph, &excerpts.shown)
            .into_iter()
            .map(|step| {
                let link = step.call.map(|call| call.link);
                CallStep {
                    symbol: self.symbol_now(step.node, excerpts),
                    depth: step.depth,
                    called_at: step.call.and_then(|call| {
                        let caller = &self.graph.symbols[call.from];
                        let now = excerpts.opened(caller)?.find(caller)?;
                        now.line_now(call.link.line?, caller)
                    }),
                    how: link.and_then(|link| link.how),
                    through: link
                        .and_then(|link| link.through)
                        .map(|method| method.qualified_name.clone()),
                    by_name_only: link.is_some_and(|link| link.by_name_only),
                    repeated: step.repeated,
                }
            })
            .collect()
    }

    fn dependents(&self, excerpts: &Excerpts) -> Vec<Dependents> {
        let symbols = self.graph.symbols;
        let is_other = |caller: Node| {
            let symbol = &symbols[caller];
            let file = excerpts.opened(symbol);
            let is_gone = file.is_some_and(|file| file.find(symbol).is_none());
            !is_gone && !excerpts.shown.contains(&caller)
        };
        excerpts
            .shown
            .iter()
            .take(MAX_DEPENDED_ON)
            .map(|&node| {
                let callers = self.graph.callers(node).iter();
                let callers = callers.filter(|link| is_other(link.to)).map(User::Symbol);
                let files = self.graph.files(node).iter();
                let files = files.map(|(file, line)| User::File(file, *line));
                let mut others: Vec<User> = callers.chain(files).collect();
                others.sort_by_key(|user| match user {
                    User::Symbol(link) => {
                        let caller = &symbols[link.to];
                        let place = (caller.file_path.as_str(), caller.start_line);
                        (link.by_name_only, place)
                    }
                    User::File(file, line) => (false, (*file, *line)),
                });
                let (tests, callers): (Vec<User>, Vec<User>) =
                    others.into_iter().partition(|user| match user {
                        User::Symbol(link) => symbols[link.to].is_test(),
                        User::File(file, _) => is_test_path(file),
                    });
                let some = |users: &[User], most: usize| -> Vec<Caller> {
                    let caller = |user: &User| match user {
                        User::Symbol(link) => Caller {
                            symbol: self.symbol_now(link.to, excerpts),
                            by_name_only: link.by_name_only,
                        },
                        User::File(file, line) => Caller {
                            symbol: SymbolRef::of_file(file, *line),
                            by_name_only: false,
                        },
                    };
                    users.iter().take(most).map(caller).collect()
                };
                Dependents {
                    symbol: self.symbol_now(node, excerpts),
                    callers: some(&callers, MAX_CALLERS),
                    callers_total: callers.len(),
                    tests: some(&tests, MAX_TESTS),
                    tests_total: tests.len(),
                }
            })
            .filter(|dependents| dependents.callers_total + dependents.tests_total > 0)
            .collect()
    }

    /// The document sections that link to or name most of the symbols shown.
    fn documents(&self, shown: &[Node]) -> Vec<SymbolRef> {
        let uids: FxHashSet<&str> = shown
            .iter()
            .map(|&node| self.graph.symbols[node].uid.as_str())
            .collect();
        let mut mentions: FxHashMap<&str, usize> = FxHashMap::default();
        for relationship in self.relationships {
            let mentions_one = matches!(
                relationship.kind,
                RelationshipKind::Mentions | RelationshipKind::References
            ) && uids.contains(relationship.target_uid.as_str());
            if mentions_one {
                *mentions.entry(&relationship.source_uid).or_default() += 1;
            }
        }
        if mentions.is_empty() {
            return Vec::new();
        }
        let mut documents: Vec<(&CodeSymbol, usize)> = self
            .graph
            .symbols
            .iter()
            .filter(|s| matches!(s.kind, SymbolKind::Section | SymbolKind::Document))
            .filter_map(|s| Some((s, *mentions.get(s.uid.as_str())?)))
            .collect();
        documents.sort_by_key(|(s, count)| {
            (
                std::cmp::Reverse(*count),
                s.file_path.as_str(),
                s.start_line,
            )
        });
        documents
            .into_iter()
            .take(MAX_DOCUMENTS)
            .map(|(s, _)| SymbolRef::of(s))
            .collect()
    }

    /// The symbol where it is now, by its present name. In a file that was
    /// not opened for this answer, or no longer defines it, that is where it
    /// was analyzed.
    fn symbol_now(&self, node: Node, excerpts: &Excerpts) -> SymbolRef {
        let symbol = &self.graph.symbols[node];
        let Some((file, now)) = excerpts
            .opened(symbol)
            .and_then(|file| Some((file, file.find(symbol)?)))
        else {
            return SymbolRef::of(symbol);
        };
        SymbolRef {
            qualified_name: file.qualified_name(symbol).to_string(),
            line: now.lines.start,
            ..SymbolRef::of(symbol)
        }
    }
}

// ── Choosing the source ──────────────────────────────────────────────

/// How the characters of an answer are divided.
struct Shares {
    source: usize,
    calls: usize,
    dependents: usize,
    pointers: usize,
}

impl Shares {
    /// Of an answer that says `said` between its sections.
    fn of(max_chars: usize, said: &[&str]) -> Self {
        /// Blank lines between the sections, and the line above the source.
        const BETWEEN: usize = 2 + 100;
        let connections = (max_chars / 5).min(3_200);
        let said: usize = said.iter().map(|text| text.chars().count()).sum();
        Self {
            source: max_chars.saturating_sub(connections + BETWEEN + said),
            calls: connections / 2,
            dependents: connections / 4,
            pointers: connections / 4,
        }
    }
}

/// The source chosen for an answer.
struct Excerpts<'a> {
    symbols: &'a [CodeSymbol],
    /// The files of all candidates, whether something of them is quoted or
    /// not.
    files: Vec<ChosenFile<'a>>,
    file_at: FxHashMap<&'a str, usize>,
    /// Symbols whose source is quoted, most relevant first.
    shown: Vec<Node>,
    not_shown: Vec<Node>,
    gone: Vec<Node>,
}

struct ChosenFile<'a> {
    path: &'a str,
    file: OpenFile,
    symbols: Vec<(Node, Located)>,
    parts: Vec<Lines>,
}

impl<'a> Excerpts<'a> {
    /// Quotes the `candidates` (most relevant first) in at most `max_chars`
    /// characters.
    fn collect(
        symbols: &'a [CodeSymbol],
        candidates: &[Node],
        question: &Question,
        files: &dyn SourceFiles,
        max_chars: usize,
    ) -> Self {
        let mut files: Vec<ChosenFile> = open_files(symbols, candidates, files);
        let paths = files.iter().enumerate();
        let file_at: FxHashMap<&str, usize> = paths.map(|(i, file)| (file.path, i)).collect();
        let names: FxHashSet<&str> = candidates
            .iter()
            .map(|&node| symbols[node].name.as_str())
            .collect();
        let tells = |line: &str| {
            line.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .any(|word| names.contains(word))
                || words(line).any(|word| question.terms.contains(&word.to_lowercase()))
        };

        let mut shown = Vec::new();
        let mut not_shown = Vec::new();
        let mut gone = Vec::new();
        let mut left = max_chars;
        for &node in candidates {
            let symbol = &symbols[node];
            let file = &mut files[file_at[symbol.file_path.as_str()]];
            let Some(now) = file.file.find(symbol) else {
                gone.push(node);
                continue;
            };
            let lines = now.lines;
            let parts = file.file.excerpt(symbol, lines, tells);
            let head = vec![Lines::new(
                lines.start,
                lines.end.min(lines.start + HEAD_LINES - 1),
            )];
            let added = [parts, head]
                .into_iter()
                .find_map(|parts| file.add(symbol, node, now, &parts, left));
            match added {
                Some(chars) => {
                    left -= chars;
                    shown.push(node);
                }
                None => not_shown.push(node),
            }
            if left < MIN_EXCERPT_CHARS {
                left = 0;
            }
        }
        Self {
            symbols,
            files,
            file_at,
            shown,
            not_shown,
            gone,
        }
    }

    /// The file of `symbol`, if it was opened for this answer.
    fn opened(&self, symbol: &CodeSymbol) -> Option<&OpenFile> {
        let at = *self.file_at.get(symbol.file_path.as_str())?;
        Some(&self.files[at].file)
    }

    /// The files something is quoted of.
    fn into_files(self) -> Vec<FileExcerpt> {
        self.files
            .into_iter()
            .filter(|chosen| !chosen.symbols.is_empty())
            .map(|chosen| chosen.into_excerpt(self.symbols))
            .collect()
    }
}

/// The files the `candidates` are in, in the order of their first candidate.
/// Each is read and parsed, on several threads.
fn open_files<'a>(
    symbols: &'a [CodeSymbol],
    candidates: &[Node],
    files: &dyn SourceFiles,
) -> Vec<ChosenFile<'a>> {
    let mut indexed: FxHashMap<&str, Vec<&CodeSymbol>> = FxHashMap::default();
    let mut paths: Vec<&str> = Vec::new();
    for &node in candidates {
        let path = symbols[node].file_path.as_str();
        if indexed.insert(path, Vec::new()).is_none() {
            paths.push(path);
        }
    }
    for symbol in symbols.iter().filter(|s| is_code_definition(&s.kind)) {
        if let Some(file) = indexed.get_mut(symbol.file_path.as_str()) {
            file.push(symbol);
        }
    }
    let extractors = extractors(files);
    let opened = search_threads::map_init(
        &paths,
        || (),
        |(), &path| OpenFile::open(path, &indexed[path], files, extractors),
    );
    paths
        .iter()
        .zip(opened)
        .map(|(&path, file)| ChosenFile {
            path,
            file,
            symbols: Vec::new(),
            parts: Vec::new(),
        })
        .collect()
}

impl ChosenFile<'_> {
    /// Adds `parts` for a symbol and returns the characters they take;
    /// `None`, and nothing is added, when that is more than `left`.
    fn add(
        &mut self,
        symbol: &CodeSymbol,
        node: Node,
        now: Located,
        parts: &[Lines],
        left: usize,
    ) -> Option<usize> {
        let merged = merge(self.parts.iter().chain(parts).copied().collect());
        let label = symbol_label(self.file.qualified_name(symbol), now.lines);
        let label = label.chars().count() + 2;
        let chars = label + self.chars(&merged) - self.chars(&self.parts);
        if chars > left {
            return None;
        }
        self.parts = merged;
        self.symbols.push((node, now));
        Some(chars)
    }

    /// The characters `parts` take in the answer, with the file's heading.
    fn chars(&self, parts: &[Lines]) -> usize {
        if parts.is_empty() {
            return 0;
        }
        let heading = self.path.chars().count() + HEADING_CHARS;
        let quoted: usize = parts
            .iter()
            .map(|&part| quoted(&self.file, part).chars().count() + GAP.len() + 1)
            .sum();
        heading + quoted
    }

    fn into_excerpt(mut self, symbols: &[CodeSymbol]) -> FileExcerpt {
        self.symbols
            .sort_by_key(|(_, now)| (now.lines.start, std::cmp::Reverse(now.lines.end)));
        FileExcerpt {
            path: self.path.to_string(),
            source: self.file.state,
            whole: self.file.is_whole(&self.parts),
            symbols: self
                .symbols
                .iter()
                .map(|&(node, now)| ShownSymbol {
                    qualified_name: self.file.qualified_name(&symbols[node]).to_string(),
                    kind: symbols[node].kind.to_string(),
                    lines: now.lines,
                })
                .collect(),
            parts: self
                .parts
                .iter()
                .map(|&lines| Excerpt {
                    lines,
                    text: quoted(&self.file, lines),
                })
                .collect(),
        }
    }
}

/// `parts` in file order, with overlapping and adjacent ones joined. A gap of
/// one or two lines is closed: marking it takes as much room.
fn merge(mut parts: Vec<Lines>) -> Vec<Lines> {
    parts.sort_unstable();
    let mut merged: Vec<Lines> = Vec::new();
    for part in parts {
        match merged.last_mut() {
            Some(last) if part.start <= last.end + 3 => last.end = last.end.max(part.end),
            _ => merged.push(part),
        }
    }
    merged
}

/// The lines as `<number><TAB><text>`, the way editors and agents show them.
fn quoted(file: &OpenFile, lines: Lines) -> String {
    let mut out = String::new();
    for line in lines.start..=lines.end {
        if let Some(text) = file.line(line) {
            let rest = if is_cut(text) { GAP } else { "" };
            let _ = writeln!(out, "{line}\t{}{rest}", prefix_chars(text, MAX_LINE_CHARS));
        }
    }
    out
}

// ── Text ─────────────────────────────────────────────────────────────

/// Where something of a file is left out.
const GAP: &str = "...";
/// `## `, `: `, the note on the source and the line ends of a file's heading.
const HEADING_CHARS: usize = 60;

fn symbol_label(qualified_name: &str, lines: Lines) -> String {
    format!("{qualified_name} ({}-{})", lines.start, lines.end)
}

impl Exploration {
    /// The answer to `question` from `files` before anything is found.
    fn empty(
        question: &str,
        question_cut: bool,
        files: &dyn SourceFiles,
        options: &ExploreOptions,
    ) -> Self {
        // It stands among the answer's own words, on one line.
        let on_one_line = |directory: Option<&Path>| {
            let directory = directory?.display().to_string();
            (!directory.contains(char::is_control)).then_some(directory)
        };
        Self {
            question: question.to_string(),
            question_cut,
            root: on_one_line(files.root()),
            analyzed_root: on_one_line(files.analyzed_root()),
            calls: Vec::new(),
            files: Vec::new(),
            dependents: Vec::new(),
            documents: Vec::new(),
            not_shown: Vec::new(),
            gone: Vec::new(),
            max_chars: options.max_chars,
        }
    }

    /// Whether nothing in the index fits the question.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.not_shown.is_empty() && self.gone.is_empty()
    }

    /// The whole answer as text, at most [`ExploreOptions::max_chars`]
    /// characters.
    pub fn render_text(&self) -> String {
        if self.is_empty() {
            let note = self.cut_note();
            return format!("Nothing in the index fits this question.\n{note}");
        }
        let mut source = self.render_source();
        if !source.is_empty() {
            source = format!("{}\n{source}", self.source_heading());
        }
        [self.render_calls(), source, self.render_connections()]
            .into_iter()
            .filter(|section| !section.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The calls between the symbols shown; empty when there are none.
    pub fn render_calls(&self) -> String {
        section(
            "Calls between these symbols:",
            &self.calls,
            self.shares().calls,
            |step, room| Some(step.line()).filter(|line| line.chars().count() < room),
        )
    }

    fn shares(&self) -> Shares {
        Shares::of(self.max_chars, &[&self.place(), &self.cut_note()])
    }

    /// The line that says what was not read of the question; empty when it
    /// was read whole. [`render_connections`](Self::render_connections) ends
    /// with it.
    pub fn cut_note(&self) -> String {
        if !self.question_cut {
            return String::new();
        }
        format!(
            "The question is long: only its first and last {READ_CHARS} characters were read.\n"
        )
    }

    /// Where the source is, as part of the line above it.
    fn place(&self) -> String {
        match (&self.root, &self.analyzed_root) {
            (Some(root), Some(analyzed)) => format!(" in {root} (the index is of {analyzed})"),
            (Some(root), None) => format!(" in {root}"),
            (None, _) => String::new(),
        }
    }

    /// The line above [`render_source`](Self::render_source): where the
    /// source is from, and whether the reader still has to open the files.
    pub fn source_heading(&self) -> String {
        let from_index = |file: &&FileExcerpt| file.source == SourceState::FromIndex;
        let indexed = self.files.iter().filter(from_index).count();
        if indexed == self.files.len() {
            return "Source, as it was analyzed:".to_string();
        }
        let place = self.place();
        if indexed == 0 {
            format!("Source{place}, as it is on disk now; no need to open these files again:")
        } else {
            format!("Source{place}, as it is on disk now unless marked [from the index]:")
        }
    }

    /// The quoted source of every file. This is indexed text: a tool that
    /// passes it on frames it as data.
    pub fn render_source(&self) -> String {
        let mut out = String::new();
        for file in &self.files {
            let symbols: Vec<String> = file
                .symbols
                .iter()
                .map(|s| symbol_label(&s.qualified_name, s.lines))
                .collect();
            let note = match (file.source, file.whole) {
                (SourceState::FromIndex, _) => " [from the index]",
                (SourceState::ChangedSinceAnalysis, _) => " [changed since analysis]",
                (SourceState::Current, true) => " [whole file]",
                (SourceState::Current, false) => "",
            };
            if !out.is_empty() {
                out.push('\n');
            }
            let _ = writeln!(out, "## {}: {}{note}", file.path, symbols.join(", "));
            for (i, part) in file.parts.iter().enumerate() {
                if i > 0 {
                    let _ = writeln!(out, "{GAP}");
                }
                out.push_str(&part.text);
            }
            let shown_to = file.parts.last().map_or(0, |part| part.lines.end);
            if file.symbols.iter().any(|s| s.lines.end > shown_to) {
                let _ = writeln!(out, "{GAP}");
            }
        }
        out
    }

    /// Who else depends on the symbols, what their files no longer define,
    /// where they are documented, and what was left out of the answer or not
    /// read of the question.
    pub fn render_connections(&self) -> String {
        let shares = self.shares();
        let mut out = section(
            "Also depend on them:",
            &self.dependents,
            shares.dependents,
            Dependents::line,
        );
        let pointers = [
            Pointers {
                heading: "In the index, but no longer on disk:",
                items: self.gone.iter().map(place).collect(),
            },
            // Of a document only the place: its headings are prose, and prose
            // from the index is shown as data, never next to our own words.
            Pointers {
                heading: "Documented in:",
                items: self.documents.iter().map(SymbolRef::location).collect(),
            },
            Pointers {
                heading: "Related, not shown:",
                items: self.not_shown.iter().map(place).collect(),
            },
        ];
        let mut left = shares.pointers;
        for (i, some) in pointers.iter().enumerate() {
            // However many these are, the others say how many they are.
            let others = pointers[i + 1..].iter().map(Pointers::count);
            let others: usize = others.map(|line| line.chars().count()).sum();
            let line = some.line(left.saturating_sub(others));
            left = left.saturating_sub(line.chars().count());
            out.push_str(&line);
        }
        out.push_str(&self.cut_note());
        out
    }
}

impl CallStep {
    fn line(&self) -> String {
        let mut line = "  ".repeat(self.depth);
        line.push_str(&place(&self.symbol));
        if let Some(at) = self.called_at {
            let _ = match self.how {
                Some(how) => write!(line, ", used at line {at} ({})", how.label()),
                None => write!(line, ", called at line {at}"),
            };
        }
        if let Some(method) = &self.through {
            let _ = write!(line, " via {method}");
        }
        if self.by_name_only {
            line.push_str(BY_NAME_ONLY);
        }
        if self.repeated {
            line.push_str(" (see above)");
        }
        line
    }
}

/// Behind a call nothing but the name of the function speaks for.
const BY_NAME_ONLY: &str = " (matched by name)";

impl Dependents {
    /// The callers and tests in fewer than `room` characters: some of them by
    /// name, or how many there are.
    fn line(&self, room: usize) -> Option<String> {
        [MAX_CALLERS, 1, 0]
            .into_iter()
            .map(|named| self.line_naming(named))
            .find(|line| line.chars().count() < room)
    }

    /// The line that names at most `most` callers and as many tests.
    fn line_naming(&self, most: usize) -> String {
        let groups = [
            ("callers", &self.callers, self.callers_total),
            ("tests", &self.tests, self.tests_total),
        ];
        let groups: Vec<String> = groups
            .into_iter()
            .filter(|(_, _, total)| *total > 0)
            .map(|(label, callers, total)| {
                let named: Vec<String> = callers.iter().take(most).map(Caller::place).collect();
                match total - named.len() {
                    more if named.is_empty() => format!("{label} {more}"),
                    0 => format!("{label} {}", named.join(", ")),
                    more => format!("{label} {}, +{more} more", named.join(", ")),
                }
            })
            .collect();
        format!("  {}: {}", self.symbol.qualified_name, groups.join("; "))
    }
}

impl Caller {
    fn place(&self) -> String {
        let certainty = if self.by_name_only { BY_NAME_ONLY } else { "" };
        format!("{}{certainty}", place(&self.symbol))
    }
}

/// `name file:line`; of a file only the latter.
fn place(symbol: &SymbolRef) -> String {
    if symbol.kind == FILE_KIND {
        return symbol.location();
    }
    format!("{} {}", symbol.qualified_name, symbol.location())
}

/// Places the reader may want to look at next.
struct Pointers {
    heading: &'static str,
    items: Vec<String>,
}

impl Pointers {
    /// How many there are; empty without any.
    fn count(&self) -> String {
        match self.items.len() {
            0 => String::new(),
            all => format!("{} {all}\n", self.heading),
        }
    }

    /// The first of them, as many as fit in `max_chars`, or how many there
    /// are when not even one does.
    fn line(&self, max_chars: usize) -> String {
        /// `, +<n> more` and the line end.
        const MORE_CHARS: usize = 14;
        let mut line = self.heading.to_string();
        let mut chars = self.heading.chars().count();
        let mut listed = 0;
        for item in &self.items {
            let separator = if listed == 0 { " " } else { ", " };
            chars += separator.len() + item.chars().count();
            if chars + MORE_CHARS > max_chars {
                break;
            }
            line.push_str(separator);
            line.push_str(item);
            listed += 1;
        }
        match self.items.len() - listed {
            _ if listed == 0 => return self.count(),
            0 => line.push('\n'),
            more => {
                let _ = writeln!(line, ", +{more} more");
            }
        }
        line
    }
}

/// A heading and as many `items` as fit in `max_chars`, with the number of
/// those that do not; empty without items. `line` writes one in fewer
/// characters than there is room for, if it can.
fn section<T>(
    heading: &str,
    items: &[T],
    max_chars: usize,
    line: impl Fn(&T, usize) -> Option<String>,
) -> String {
    /// `  ... +<n> more` and the line end.
    const MORE_CHARS: usize = 18;
    if items.is_empty() {
        return String::new();
    }
    let mut out = format!("{heading}\n");
    let mut room = max_chars.saturating_sub(heading.chars().count() + 1 + MORE_CHARS);
    let mut listed = 0;
    for line in items.iter().map_while(|item| {
        let line = line(item, room)?;
        room -= line.chars().count() + 1;
        Some(line)
    }) {
        let _ = writeln!(out, "{line}");
        listed += 1;
    }
    match items.len() - listed {
        0 => {}
        _ if listed == 0 => return format!("{heading} (no room to list them)\n"),
        more => {
            let _ = writeln!(out, "  ... +{more} more");
        }
    }
    out
}

/// Symbols and calls for the tests of this module.
#[cfg(test)]
mod test_index {
    use myceliums_storage::{CodeSymbol, Relationship, RelationshipKind, SymbolKind};

    /// A function on the lines 1 and following of its file.
    pub(super) fn symbol(qualified_name: &str, file: &str, content: &str) -> CodeSymbol {
        CodeSymbol {
            uid: format!("{file}:{qualified_name}"),
            name: qualified_name
                .rsplit('.')
                .next()
                .unwrap_or(qualified_name)
                .to_string(),
            qualified_name: qualified_name.to_string(),
            kind: SymbolKind::Function,
            file_path: file.to_string(),
            start_line: 1,
            end_line: content.lines().count().max(1) as u32,
            signature: content.lines().next().unwrap_or_default().to_string(),
            content: content.to_string(),
            repo_id: "repo".to_string(),
            metadata: None,
        }
    }

    /// `caller` calls `callee` at `line`, resolved as `label`.
    pub(super) fn call(
        caller: &CodeSymbol,
        callee: &CodeSymbol,
        line: u32,
        label: &str,
    ) -> Relationship {
        Relationship {
            uid: format!("{}->{}", caller.uid, callee.uid),
            source_uid: caller.uid.clone(),
            target_uid: callee.uid.clone(),
            kind: RelationshipKind::Calls,
            repo_id: "repo".to_string(),
            metadata: format!("line:{line};resolved:{label}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_index::{call, symbol};
    use super::*;
    use proptest::prelude::*;
    use std::collections::HashMap;

    /// Files by path.
    #[derive(Default)]
    struct Texts(HashMap<String, String>);

    impl SourceFiles for Texts {
        fn read(&self, path: &str) -> PresentFile {
            match self.0.get(path) {
                Some(text) => PresentFile::Text(text.clone()),
                None => PresentFile::Unreadable,
            }
        }
    }

    /// The symbols of `sources` (path, text) as the analyzer parses them.
    fn analyzed(sources: &[(&str, &str)]) -> (Vec<CodeSymbol>, Texts) {
        use crate::parser::{to_code_symbols, SourceLanguage, SourceParser};
        let symbols = sources
            .iter()
            .flat_map(|(path, text)| {
                let mut parser = SourceParser::new(SourceLanguage::TypeScript).unwrap();
                to_code_symbols(&parser.parse(text).unwrap().symbols, path, "repo")
            })
            .collect();
        let files = sources
            .iter()
            .map(|(path, text)| (path.to_string(), text.to_string()))
            .collect();
        (symbols, Texts(files))
    }

    fn named<'a>(symbols: &'a [CodeSymbol], name: &str) -> &'a CodeSymbol {
        symbols.iter().find(|s| s.qualified_name == name).unwrap()
    }

    fn ask(
        symbols: &[CodeSymbol],
        calls: &[Relationship],
        files: &dyn SourceFiles,
        question: &str,
        max_chars: usize,
    ) -> Exploration {
        let explorer = Explorer::new(symbols, calls);
        explorer.explore(question, &[], files, &ExploreOptions { max_chars })
    }

    const SESSION: &str = "import { now } from './clock';

export class SessionStore {
  get(id: string) {
    return this.expire(this.items[id]);
  }

  expire(session) {
    return session.until < now() ? undefined : session;
  }
}
";
    const CLOCK: &str = "export function now() {
  return Date.now();
}
";
    const API: &str = "export function handle(request) {
  return store.get(request.session);
}
";

    #[test]
    fn an_answer_has_calls_source_and_callers() {
        let (symbols, files) = analyzed(&[
            ("src/session.ts", SESSION),
            ("src/clock.ts", CLOCK),
            ("src/api.ts", API),
        ]);
        let calls = [
            call(
                named(&symbols, "SessionStore.get"),
                named(&symbols, "SessionStore.expire"),
                5,
                "exact",
            ),
            call(
                named(&symbols, "SessionStore.expire"),
                named(&symbols, "now"),
                9,
                "import",
            ),
            call(
                named(&symbols, "handle"),
                named(&symbols, "SessionStore.get"),
                2,
                "name-match",
            ),
        ];
        let answer = ask(
            &symbols,
            &calls,
            &files,
            "how does a session expire?",
            12_000,
        );
        let text = answer.render_text();
        assert!(text.starts_with("Calls between these symbols:\n"), "{text}");
        for expected in [
            "SessionStore.expire src/session.ts:8, called at line 5\n",
            "now src/clock.ts:1, called at line 9\n",
            "## src/session.ts: SessionStore (3-11), SessionStore.get (4-6), SessionStore.expire (8-10) [whole file]\n1\timport { now } from './clock';\n",
            "9\t    return session.until < now() ? undefined : session;\n",
        ] {
            assert!(text.contains(expected), "{expected} missing from {text}");
        }
    }

    #[test]
    fn a_changed_file_is_quoted_as_it_is_now() {
        let (symbols, mut files) = analyzed(&[("src/session.ts", SESSION)]);
        let calls = [call(
            named(&symbols, "SessionStore.get"),
            named(&symbols, "SessionStore.expire"),
            5,
            "exact",
        )];
        let now = SESSION
            .replace("import { now }", "// Sessions.\nimport { now }")
            .replace("until <", "until <=");
        files.0.insert("src/session.ts".to_string(), now);
        let answer = ask(
            &symbols,
            &calls,
            &files,
            "how does a session expire?",
            12_000,
        );
        let text = answer.render_text();
        assert!(text.contains("[changed since analysis]"), "{text}");
        assert!(
            text.contains("10\t    return session.until <= now()"),
            "{text}"
        );
        // The caller only moved, and the call with it.
        assert!(
            text.contains("  SessionStore.expire src/session.ts:9, called at line 6\n"),
            "{text}"
        );
    }

    #[test]
    fn members_of_a_renamed_class_are_named_as_they_are_now() {
        let (symbols, mut files) = analyzed(&[("src/session.ts", SESSION)]);
        let calls = [call(
            named(&symbols, "SessionStore.get"),
            named(&symbols, "SessionStore.expire"),
            5,
            "exact",
        )];
        let now = SESSION.replace("class SessionStore", "class Sessions");
        files.0.insert("src/session.ts".to_string(), now);
        let question = "how does a session expire?";
        let text = ask(&symbols, &calls, &files, question, 12_000).render_text();
        for line in [
            "Sessions.get src/session.ts:4\n",
            "  Sessions.expire src/session.ts:8, called at line 5\n",
            "## src/session.ts: Sessions.get (4-6), Sessions.expire (8-10) [",
            "no longer on disk: SessionStore src/session.ts:3\n",
        ] {
            assert!(text.contains(line), "{line} in {text}");
        }
    }

    #[test]
    fn the_line_of_a_call_is_not_known_in_a_changed_function() {
        let (symbols, mut files) = analyzed(&[("src/session.ts", SESSION)]);
        let calls = [call(
            named(&symbols, "SessionStore.get"),
            named(&symbols, "SessionStore.expire"),
            5,
            "exact",
        )];
        let now = SESSION.replace("    return this.expire(", "\n    return this.expire(");
        files.0.insert("src/session.ts".to_string(), now);
        let text = ask(&symbols, &calls, &files, "expire a session", 12_000).render_text();
        assert!(
            text.contains("  SessionStore.expire src/session.ts:9\n"),
            "{text}"
        );
    }

    #[test]
    fn what_a_file_no_longer_defines_is_said_not_quoted() {
        let (symbols, mut files) = analyzed(&[("src/clock.ts", CLOCK)]);
        files.0.insert(
            "src/clock.ts".to_string(),
            "export const x = 1;\n".to_string(),
        );
        let answer = ask(
            &symbols,
            &[],
            &files,
            "what does `now()` return in clock.ts",
            12_000,
        );
        assert!(answer.files.is_empty());
        assert_eq!(answer.gone.len(), 1);
        assert!(
            answer
                .render_text()
                .contains("In the index, but no longer on disk: now src/clock.ts:1\n"),
            "{}",
            answer.render_text()
        );
    }

    /// However small the answer and long the path: it says something.
    #[test]
    fn what_there_is_no_room_for_is_counted() {
        let path = format!("src/{}/clock.ts", "deep/".repeat(60));
        let (symbols, mut files) = analyzed(&[(&path, CLOCK)]);
        files.0.insert(path.clone(), String::new());
        let answer = ask(&symbols, &[], &files, "what does `now()` return", 1_600);
        assert_eq!(
            answer.render_text(),
            "In the index, but no longer on disk: 1\n"
        );
    }

    #[test]
    fn what_is_left_out_of_a_file_is_marked() {
        let long = "x".repeat(MAX_LINE_CHARS);
        let body: String = (0..60).map(|i| format!("  step({i});\n")).collect();
        let text = format!(
            "export function expire() {{\n  log(\"{long}\");\n{body}}}\n\n{}",
            "// more\n".repeat(300)
        );
        let (symbols, files) = analyzed(&[("src/session.ts", &text)]);
        let whole = ask(&symbols, &[], &files, "expire", 12_000).render_text();
        assert!(whole.contains("\n3\t  step(0);\n"), "{whole}");
        assert!(whole.contains(&format!("2\t  log(\"{}...\n", &long[..393])));
        assert!(whole.ends_with("\n63\t}\n"), "{whole}");
        // Room for its first lines only.
        let head = ask(&symbols, &[], &files, "expire", 1_600).render_text();
        assert!(head.ends_with("\n12\t  step(9);\n...\n"), "{head}");
    }

    #[test]
    fn the_reader_learns_which_files_are_not_from_disk() {
        let (symbols, mut files) = analyzed(&[
            ("src/session.ts", SESSION),
            ("src/clock.ts", CLOCK),
            ("src/api.ts", API),
        ]);
        let heading = |files: &Texts| {
            let question = "how do session.ts and clock.ts work together";
            let answer = ask(&symbols, &[], files, question, 12_000);
            assert!(answer.files.len() > 1, "{}", answer.render_text());
            (answer.source_heading(), answer.render_source())
        };
        let (all, _) = heading(&files);
        assert_eq!(
            all,
            "Source, as it is on disk now; no need to open these files again:"
        );
        files.0.remove("src/clock.ts");
        let (some, source) = heading(&files);
        assert_eq!(
            some,
            "Source, as it is on disk now unless marked [from the index]:"
        );
        assert!(source.contains("## src/clock.ts: now (1-3) [from the index]\n"));
        files.0.clear();
        let (none, _) = heading(&files);
        assert_eq!(none, "Source, as it was analyzed:");
    }

    #[test]
    fn a_caller_matched_by_name_is_a_guess() {
        let mut symbols = vec![symbol("now", "clock.ts", "")];
        symbols.extend((0..4).map(|i| symbol(&format!("f{i}"), &format!("f{i}.ts"), "")));
        let calls: Vec<Relationship> = symbols[1..]
            .iter()
            .zip(["name-match", "exact", "ambiguous", "import"])
            .map(|(caller, label)| call(caller, &symbols[0], 1, label))
            .collect();
        let asked = Question::new("now");
        let excerpts = Excerpts::collect(&symbols, &[0], &asked, &Texts::default(), 1_000);
        let dependents = Explorer::new(&symbols, &calls).dependents(&excerpts);
        let line = |room| dependents[0].line(room);
        assert_eq!(
            line(200).unwrap(),
            "  now: callers f1 f1.ts:1, f3 f3.ts:1, f0 f0.ts:1 (matched by name), +1 more"
        );
        // With less room: one of them, then how many there are.
        assert_eq!(line(60).unwrap(), "  now: callers f1 f1.ts:1, +3 more");
        assert_eq!(line(30).unwrap(), "  now: callers 4");
        assert_eq!(line(10), None);
    }

    /// The files of a worktree, where the checkout at `/main` was analyzed.
    struct Worktree(Texts);

    impl SourceFiles for Worktree {
        fn read(&self, path: &str) -> PresentFile {
            self.0.read(path)
        }
        fn root(&self) -> Option<&Path> {
            Some(Path::new("/worktree"))
        }
        fn analyzed_root(&self) -> Option<&Path> {
            Some(Path::new("/main"))
        }
    }

    #[test]
    fn the_reader_learns_which_checkout_the_source_is_from() {
        let (symbols, files) = analyzed(&[("src/clock.ts", CLOCK)]);
        let answer = ask(&symbols, &[], &Worktree(files), "`now()`", 12_000);
        assert_eq!(
            answer.source_heading(),
            "Source in /worktree (the index is of /main), as it is on disk now; no need to open these files again:"
        );
        // A long path takes its room from the source, not from the limit.
        let main = analyzed(&[("src/clock.ts", CLOCK)]).1;
        let in_main = ask(&symbols, &[], &main, "`now()`", 12_000);
        assert_eq!(
            in_main.shares().source - answer.shares().source,
            " in /worktree (the index is of /main)".len()
        );
    }

    #[test]
    fn dependents_are_named_where_they_are_now() {
        let (symbols, mut files) = analyzed(&[("src/session.ts", SESSION), ("src/api.ts", API)]);
        let (get, expire) = (
            named(&symbols, "SessionStore.get"),
            named(&symbols, "SessionStore.expire"),
        );
        // A test block, which is in no symbol (#220).
        let mut test = call(expire, expire, 0, "");
        test.source_uid = "a test file".to_string();
        test.kind = RelationshipKind::LeadsTo;
        test.metadata = r#"{"how":"top-level","line":9,"file":"src/api.test.ts"}"#.to_string();
        let calls = [
            call(get, expire, 5, "exact"),
            call(named(&symbols, "handle"), expire, 2, "exact"),
            test,
        ];
        // Only `expire` and the class are shown.
        let depend = |files: &Texts| {
            let shown: Vec<Node> = (0..symbols.len())
                .filter(|&node| symbols[node].uid == expire.uid)
                .collect();
            let asked = Question::new("expire");
            let excerpts = Excerpts::collect(&symbols, &shown, &asked, files, 9_000);
            let dependents = Explorer::new(&symbols, &calls).dependents(&excerpts);
            dependents[0].line(200).unwrap()
        };
        assert_eq!(
            depend(&files),
            "  SessionStore.expire: callers handle src/api.ts:1, SessionStore.get src/session.ts:4; \
             tests src/api.test.ts:9"
        );
        let moved = format!("// Sessions.\n{SESSION}");
        files.0.insert("src/session.ts".to_string(), moved);
        assert!(depend(&files).contains("SessionStore.get src/session.ts:5;"));
        // Who is gone calls nobody.
        let gone = SESSION.replace("  get(id: string)", "  fetch(id: string)");
        files.0.insert("src/session.ts".to_string(), gone);
        assert_eq!(
            depend(&files),
            "  SessionStore.expire: callers handle src/api.ts:1; tests src/api.test.ts:9"
        );
    }

    /// The first list can be long enough to fill the room of all of them.
    #[test]
    fn every_list_says_at_least_how_long_it_is() {
        let functions: Vec<(String, String)> = (0..MAX_CANDIDATES)
            .map(|i| {
                let body = "  step();\n".repeat(20);
                (
                    format!("src/{}/f{i}.ts", "deep/".repeat(10)),
                    format!("export function expire{i}() {{\n{body}}}\n"),
                )
            })
            .collect();
        let sources: Vec<(&str, &str)> = functions
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
            .collect();
        let (mut symbols, mut files) = analyzed(&sources);
        for (path, _) in &functions[..12] {
            files.0.insert(path.clone(), String::new());
        }
        let mut mentions = Vec::new();
        for i in 0..MAX_DOCUMENTS {
            let mut section = symbol("Expiry", &format!("docs/{i}.md"), "");
            section.kind = SymbolKind::Section;
            for function in &symbols[..MAX_CANDIDATES] {
                let mut mention = call(&section, function, 1, "exact");
                mention.kind = RelationshipKind::Mentions;
                mentions.push(mention);
            }
            symbols.push(section);
        }
        for max_chars in [ExploreOptions::MIN_CHARS, 4_000, 12_000] {
            let answer = ask(&symbols, &mentions, &files, "expire", max_chars);
            let text = answer.render_text();
            assert!(text.chars().count() <= max_chars, "{text}");
            let mut chars = 0;
            for (heading, items) in [
                ("In the index, but no longer on disk: ", answer.gone.len()),
                ("Documented in: ", answer.documents.len()),
                ("Related, not shown: ", answer.not_shown.len()),
            ] {
                assert!(items > 0, "{heading}{text}");
                let list = text.lines().find(|line| line.starts_with(heading));
                let list = list.unwrap_or_else(|| panic!("{heading} missing from {text}"));
                chars += list.chars().count() + 1;
            }
            let room = answer.shares().pointers;
            assert!(chars <= room, "{chars} > {room}: {text}");
        }
    }

    #[test]
    fn an_answer_says_that_its_question_was_cut() {
        let (symbols, files) = analyzed(&[("src/clock.ts", CLOCK)]);
        let log = "at step 12 of 40\n".repeat(200);
        let note = "The question is long: only its first and last 1000 characters were read.\n";
        for (question, max_chars) in [("what does `now()` return", 1_600), ("invoices", 12_000)] {
            let long = format!("{log}\n{question}");
            let text = ask(&symbols, &[], &files, &long, max_chars).render_text();
            assert!(text.ends_with(note), "{text}");
            assert!(text.chars().count() <= max_chars, "{text}");
            let answer = ask(&symbols, &[], &files, question, max_chars);
            assert!(!answer.render_text().contains(note));
            // It takes the room of source.
            let cut = ask(&symbols, &[], &files, &long, max_chars);
            let room = cut.shares().source + note.chars().count();
            assert_eq!(room, answer.shares().source);
        }
    }

    /// A size an answer cannot have, as a caller of this crate can ask for.
    #[test]
    fn any_size_can_be_asked_for() {
        let (symbols, files) = analyzed(&[("src/session.ts", SESSION)]);
        for asked in [0, 90, usize::MAX] {
            let options = ExploreOptions::with_max_chars(asked);
            let answer = Explorer::new(&symbols, &[]).explore("session", &[], &files, &options);
            let chars = answer.render_text().chars().count();
            assert!(chars <= ExploreOptions::MAX_CHARS, "{chars}");
        }
    }

    #[test]
    fn a_question_about_nothing_in_the_index_says_so() {
        let (symbols, files) = analyzed(&[("src/clock.ts", CLOCK)]);
        let answer = ask(&symbols, &[], &files, "billing invoices", 12_000);
        assert!(answer.is_empty());
        assert_eq!(
            answer.render_text(),
            "Nothing in the index fits this question.\n"
        );
        assert!(ask(&[], &[], &files, "billing", 12_000).is_empty());
    }

    #[test]
    fn what_connects_two_named_symbols_is_quoted_before_other_hits() {
        let mut symbols = vec![
            symbol("receiveOrder", "a.ts", "function receiveOrder() {}"),
            symbol("bridge", "b.ts", "function bridge() {}"),
            symbol("sendInvoice", "c.ts", "function sendInvoice() {}"),
        ];
        symbols.extend((0..30).map(|i| symbol(&format!("order{i}"), &format!("o{i}.ts"), "")));
        let calls = [
            call(&symbols[0], &symbols[1], 1, "exact"),
            call(&symbols[1], &symbols[2], 1, "exact"),
        ];
        let files = Texts::default();
        let answer = ask(
            &symbols,
            &calls,
            &files,
            "how does receiveOrder reach sendInvoice",
            2_000,
        );
        let tree: Vec<(usize, &str)> = answer
            .calls
            .iter()
            .map(|step| (step.depth, step.symbol.name.as_str()))
            .collect();
        assert_eq!(
            tree,
            [(0, "receiveOrder"), (1, "bridge"), (2, "sendInvoice")]
        );
    }

    #[test]
    fn parts_close_to_each_other_are_joined() {
        assert_eq!(
            merge(vec![Lines::new(9, 12), Lines::new(1, 3), Lines::new(6, 7)]),
            [Lines::new(1, 12)]
        );
        assert_eq!(
            merge(vec![Lines::new(1, 3), Lines::new(7, 9)]),
            [Lines::new(1, 3), Lines::new(7, 9)]
        );
    }

    proptest! {
        /// Whatever the index holds, an answer keeps its size limit, quotes
        /// lines that are in the file, and is the same every time.
        #[test]
        fn an_answer_keeps_its_limit(
            functions in proptest::collection::vec(("(get|set|run)(User|Order|Ü)", 0..120usize, 0..4usize), 1..25),
            calls in proptest::collection::vec((0..25usize, 0..25usize), 0..60),
            question in "(how|where) (get|set|run|user|order|getUser|f1.ts)( user| order| tests)?",
            max_chars in ExploreOptions::MIN_CHARS..9_000usize,
        ) {
            let mut texts: HashMap<String, String> = HashMap::new();
            let mut symbols = Vec::new();
            for (i, (name, lines, file)) in functions.iter().enumerate() {
                let body: String = (0..*lines).map(|l| format!("  step({l});\n")).collect();
                let path = format!("f{file}.ts");
                let text = texts.entry(path.clone()).or_default();
                let start = text.lines().count() as u32 + 1;
                let content = format!("function {name}{i}() {{\n{body}}}");
                let mut function = symbol(&format!("{name}{i}"), &path, &content);
                function.end_line = start + function.end_line - 1;
                function.start_line = start;
                text.push_str(&content);
                text.push('\n');
                symbols.push(function);
            }
            let calls: Vec<Relationship> = calls
                .iter()
                .filter(|(a, b)| *a < symbols.len() && *b < symbols.len())
                .map(|(a, b)| call(&symbols[*a], &symbols[*b], 1, "name-match"))
                .collect();
            let files = Texts(texts);
            let answer = ask(&symbols, &calls, &files, &question, max_chars);
            let text = answer.render_text();
            prop_assert!(
                text.chars().count() <= max_chars,
                "{} > {max_chars}",
                text.chars().count()
            );
            for file in &answer.files {
                let now: Vec<&str> = files.0[&file.path].lines().collect();
                for line in file.parts.iter().flat_map(|part| part.text.lines()) {
                    let (number, quoted) = line.split_once('\t').unwrap();
                    prop_assert_eq!(now[number.parse::<usize>().unwrap() - 1], quoted);
                }
            }
            prop_assert_eq!(
                text,
                ask(&symbols, &calls, &files, &question, max_chars).render_text()
            );
        }
    }
}
