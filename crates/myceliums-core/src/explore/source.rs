//! The current source of the symbols an answer shows.
//!
//! The index knows where a symbol was when it was analyzed. An answer that is
//! read instead of the file must show the file as it is now, so the lines come
//! from disk, and the file is parsed again to find the symbols in it. That a
//! symbol's lines still read the same is not enough: they can belong to
//! another definition by now (`impl From<A> for X` is `impl From<A> for Y`),
//! and new ones can stand next to them.

use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

use myceliums_storage::{CodeSymbol, SymbolKind};
use rustc_hash::FxHashMap;
use serde::Serialize;
use tree_sitter::Point;

use super::declaration::declaring_line;
use super::relevance::is_type;
use crate::config::{ProjectConfig, CONFIG_FILENAME};
use crate::error::Result;
use crate::navigation::is_code_definition;
use crate::parser::{ParseResult, SourceLanguage, SourceParser};

/// A file as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresentFile {
    /// Its text.
    Text(String),
    /// It was deleted or moved.
    Missing,
    /// Nothing can be said about it: it cannot be read, or not as text.
    Unreadable,
}

/// The present state of a repository's files.
pub trait SourceFiles: Sync {
    /// The file at `path`, relative to the repository.
    fn read(&self, path: &str) -> PresentFile;

    /// The directory they are in, for the reader of an answer.
    fn root(&self) -> Option<&Path> {
        None
    }

    /// The directory that was analyzed, when that is another checkout of the
    /// repository.
    fn analyzed_root(&self) -> Option<&Path> {
        None
    }
}

/// Lines `start` to `end`, 1-based and inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Lines {
    /// First line.
    pub start: u32,
    /// Last line.
    pub end: u32,
}

impl Lines {
    pub(super) fn new(start: u32, end: u32) -> Self {
        Self {
            start,
            end: end.max(start),
        }
    }

    fn one(line: u32) -> Self {
        Self::new(line, line)
    }

    pub(super) fn count(&self) -> u32 {
        self.end - self.start + 1
    }

    pub(super) fn contains(&self, line: u32) -> bool {
        (self.start..=self.end).contains(&line)
    }
}

/// Where the shown lines of a file come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    /// From disk; the file defines what it defined when it was analyzed.
    Current,
    /// From disk; the file changed since the analysis, and its symbols were
    /// looked up in the new text.
    ChangedSinceAnalysis,
    /// From the index: the file cannot be read or parsed, or is a notebook,
    /// whose lines are not those of its cells.
    FromIndex,
}

/// A type or function longer than this is shown in part.
const MAX_TYPE_LINES: u32 = 40;
const MAX_FUNCTION_LINES: u32 = 110;
/// Of a long type: the lines before its first member, and the first line of
/// each member.
const TYPE_HEAD_LINES: u32 = 30;
const TYPE_MEMBERS: usize = 40;
/// Of a long function: its beginning, and the lines around those that say
/// something about the question.
const FUNCTION_HEAD_LINES: u32 = 25;
const FOCUS_CONTEXT_LINES: u32 = 4;
const FOCUS_LINES: usize = 8;
/// Comment, attribute and decorator lines shown above a definition.
const LEADING_LINES: u32 = 12;
/// The name of a definition is looked for in its first lines only. The
/// annotations of a web endpoint can take more than 30.
const DECLARATION_LINES: u32 = 80;
/// A docstring longer than this is cut after its first paragraph, or after
/// this many lines: the rest repeats parameters and version notes.
const DOCSTRING_LINES: u32 = 6;
/// A file up to this size is shown whole: its imports and constants would
/// otherwise send the reader to it.
const SMALL_FILE_CHARS: usize = 1_800;
/// A longer line is cut.
pub(super) const MAX_LINE_CHARS: usize = 400;
/// Parsing a file may take this long.
const PARSE_TIMEOUT: Duration = Duration::from_secs(2);

/// How an analysis gets the definitions of a file.
type Extractor = fn(&mut SourceParser, &str) -> Result<ParseResult>;

/// Both ways to do it, first the one the project of `files` chose
/// (`analysis.use_dsl`).
pub(super) fn extractors(files: &dyn SourceFiles) -> [Extractor; 2] {
    let config: ProjectConfig = match files.read(CONFIG_FILENAME) {
        PresentFile::Text(config) => toml::from_str(&config).unwrap_or_default(),
        _ => ProjectConfig::default(),
    };
    if config.analysis.use_dsl {
        [SourceParser::parse_with_dsl, SourceParser::parse]
    } else {
        [SourceParser::parse, SourceParser::parse_with_dsl]
    }
}

/// A definition and the lines it is on.
struct Definition {
    name: String,
    qualified_name: String,
    kind: SymbolKind,
    lines: Lines,
}

/// Where a symbol of the index is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Located {
    pub(super) lines: Lines,
    /// Whether it still reads as it did when it was analyzed.
    pub(super) as_analyzed: bool,
}

impl Located {
    /// Where line `line` of `symbol`, as it was analyzed, is now; `None` when
    /// the symbol was changed since.
    pub(super) fn line_now(&self, line: u32, symbol: &CodeSymbol) -> Option<u32> {
        let into_symbol = line.checked_sub(symbol.start_line)?;
        self.as_analyzed.then(|| self.lines.start + into_symbol)
    }
}

/// A file an answer quotes.
pub(super) struct OpenFile {
    language: Option<SourceLanguage>,
    /// Line 1 first; `None` for a line the index does not hold.
    text: Vec<Option<String>>,
    definitions: Vec<Definition>,
    /// The symbols of the index that are still there, by uid.
    located: FxHashMap<String, Located>,
    pub(super) state: SourceState,
}

impl OpenFile {
    /// Opens the file at `path`, whose definitions in the index are `indexed`
    /// and were most likely found by the first of the `extractors`.
    pub(super) fn open(
        path: &str,
        indexed: &[&CodeSymbol],
        files: &dyn SourceFiles,
        extractors: [Extractor; 2],
    ) -> Self {
        let language = language_of(path);
        let text = match files.read(path) {
            PresentFile::Text(text) if language != Some(SourceLanguage::Jupyter) => text,
            PresentFile::Missing => {
                return Self {
                    language,
                    text: Vec::new(),
                    definitions: Vec::new(),
                    located: FxHashMap::default(),
                    state: SourceState::ChangedSinceAnalysis,
                }
            }
            PresentFile::Text(_) | PresentFile::Unreadable => {
                return Self::from_index(language, indexed)
            }
        };
        let lines: Vec<&str> = text.lines().collect();
        let now = language.and_then(|language| locate(indexed, &text, path, language, extractors));
        let (definitions, located) = match now {
            Some(found) => found,
            // It cannot be parsed: only where nothing changed is clear what
            // its lines are.
            None if indexed.iter().all(|s| is_in_place(s, &lines)) => (
                definitions_of(indexed.iter().copied()),
                as_analyzed(indexed),
            ),
            None => return Self::from_index(language, indexed),
        };
        let unchanged = definitions.len() == indexed.len() && located == as_analyzed(indexed);
        Self {
            language,
            text: lines.iter().map(|line| Some(line.to_string())).collect(),
            definitions,
            located,
            state: if unchanged {
                SourceState::Current
            } else {
                SourceState::ChangedSinceAnalysis
            },
        }
    }

    /// The lines the index holds: those of its symbols.
    fn from_index(language: Option<SourceLanguage>, indexed: &[&CodeSymbol]) -> Self {
        let mut text = Vec::new();
        for symbol in indexed {
            for (i, line) in symbol.content.lines().enumerate() {
                let at = symbol.start_line as usize + i;
                if at == 0 {
                    continue;
                }
                if text.len() < at {
                    text.resize(at, None);
                }
                text[at - 1].get_or_insert_with(|| line.to_string());
            }
        }
        Self {
            language,
            text,
            definitions: definitions_of(indexed.iter().copied()),
            located: as_analyzed(indexed),
            state: SourceState::FromIndex,
        }
    }

    /// Where `symbol` is now; `None` when the file no longer defines it.
    pub(super) fn find(&self, symbol: &CodeSymbol) -> Option<Located> {
        self.located.get(&symbol.uid).copied()
    }

    /// What `symbol` is called now: the type it belongs to can have been
    /// renamed.
    pub(super) fn qualified_name<'s>(&'s self, symbol: &'s CodeSymbol) -> &'s str {
        let analyzed = symbol.qualified_name.as_str();
        let lines = self.find(symbol).map(|now| now.lines);
        let mut names = self
            .definitions
            .iter()
            .filter(|d| Some(d.lines) == lines && d.name == symbol.name)
            .map(|d| d.qualified_name.as_str());
        // Behind a syntax error the parser may not see the type.
        if names.clone().any(|name| analyzed.ends_with(name)) {
            return analyzed;
        }
        names.next().unwrap_or(analyzed)
    }

    /// The lines that explain the definition at `lines`: all of a short one,
    /// the telling parts of a long one. `focus` tells which lines are.
    pub(super) fn excerpt(
        &self,
        symbol: &CodeSymbol,
        lines: Lines,
        focus: impl Fn(&str) -> bool,
    ) -> Vec<Lines> {
        if self.is_small() {
            return vec![Lines::new(1, self.text.len() as u32)];
        }
        let whole = Lines::new(self.leading(lines.start), lines.end);
        let parts = if is_type(&symbol.kind) {
            if lines.count() <= MAX_TYPE_LINES {
                return vec![whole];
            }
            self.type_outline(symbol, whole)
        } else if lines.count() <= MAX_FUNCTION_LINES {
            vec![whole]
        } else {
            self.function_parts(whole, focus)
        };
        match self.docstring_rest(lines) {
            Some(rest) => without(parts, rest),
            None => parts,
        }
    }

    /// What is left out of a long docstring of the definition at `lines`:
    /// everything after its first paragraph but the closing quotes.
    fn docstring_rest(&self, lines: Lines) -> Option<Lines> {
        let first = self.python_body(lines)?;
        let text = self.line(first)?.trim_start();
        let opens = text.trim_start_matches(['r', 'R']);
        let quotes = ["\"\"\"", "'''"]
            .into_iter()
            .find(|quotes| opens.starts_with(quotes))?;
        if opens[quotes.len()..].contains(quotes) {
            // Opened and closed on one line: short.
            return None;
        }
        let last = (first + 1..=lines.end)
            .find(|&line| self.line(line).is_some_and(|text| text.contains(quotes)))?;
        if last - first < DOCSTRING_LINES {
            return None;
        }
        let paragraph_end = (first + 1..first + DOCSTRING_LINES)
            .find(|&line| self.line(line).is_none_or(|text| text.trim().is_empty()))
            .unwrap_or(first + DOCSTRING_LINES);
        (paragraph_end < last).then(|| Lines::new(paragraph_end, last - 1))
    }

    /// The first line of the body of the Python definition at `lines`: after
    /// the line that closes the brackets of its signature and ends in a colon.
    fn python_body(&self, lines: Lines) -> Option<u32> {
        if self.language != Some(SourceLanguage::Python) {
            return None;
        }
        let mut open_brackets = 0;
        let signature_end = (lines.start..=lines.end).find(|&line| {
            let code = python_code(self.line(line).unwrap_or(""));
            open_brackets += code.matches(['(', '[', '{']).count() as i64;
            open_brackets -= code.matches([')', ']', '}']).count() as i64;
            open_brackets == 0 && code.trim_end().ends_with(':')
        })?;
        (signature_end + 1..=lines.end).find(|&line| {
            let text = self.line(line).unwrap_or("").trim_start();
            !text.is_empty() && !text.starts_with('#')
        })
    }

    /// A long type: its declaration and fields, then one line per member.
    fn type_outline(&self, symbol: &CodeSymbol, whole: Lines) -> Vec<Lines> {
        let prefix = format!("{}.", symbol.qualified_name);
        // Those of a type in another one are named after it alone.
        let nested = |d: &Definition| {
            whole.contains(d.lines.start)
                && d.qualified_name.strip_suffix(&d.name) == Some(&format!("{}.", symbol.name))
        };
        let mut members: Vec<u32> = self
            .definitions
            .iter()
            .filter(|d| matches!(d.kind, SymbolKind::Method | SymbolKind::Function))
            .filter(|d| d.qualified_name.starts_with(&prefix) || nested(d))
            .map(|d| self.declaring_line(d))
            .collect();
        members.sort_unstable();
        members.dedup();
        let first_member = members
            .iter()
            .copied()
            .find(|&line| line > whole.start && whole.contains(line))
            .unwrap_or(whole.end + 1);
        let head = Lines::new(
            whole.start,
            (first_member - 1).min(whole.start + TYPE_HEAD_LINES - 1),
        );
        std::iter::once(head)
            .chain(members.into_iter().take(TYPE_MEMBERS).map(Lines::one))
            .collect()
    }

    /// The line of `definition` that says its name.
    fn declaring_line(&self, definition: &Definition) -> u32 {
        let Lines { start, end } = definition.lines;
        let first: Vec<&str> = (start..=end.min(start + DECLARATION_LINES))
            .map(|line| self.line(line).unwrap_or(""))
            .collect();
        start + declaring_line(&first.join("\n"), &definition.name) as u32
    }

    /// A long function: its beginning, the lines around what the question is
    /// about, and its end.
    fn function_parts(&self, whole: Lines, focus: impl Fn(&str) -> bool) -> Vec<Lines> {
        let head = Lines::new(whole.start, whole.start + FUNCTION_HEAD_LINES - 1);
        let telling = (head.end + 1..=whole.end)
            .filter(|&line| self.line(line).is_some_and(&focus))
            .take(FOCUS_LINES)
            .map(|line| {
                Lines::new(
                    line.saturating_sub(FOCUS_CONTEXT_LINES).max(whole.start),
                    (line + FOCUS_CONTEXT_LINES).min(whole.end),
                )
            });
        std::iter::once(head)
            .chain(telling)
            .chain([Lines::one(whole.end)])
            .collect()
    }

    /// The first of the comment, attribute and decorator lines right above
    /// line `start`.
    fn leading(&self, start: u32) -> u32 {
        let mut first = start;
        while first > 1 && start - first < LEADING_LINES {
            let above = self.line(first - 1).unwrap_or("").trim_start();
            let leads = ["//", "/*", "*", "#", "@", "--", "'''"]
                .iter()
                .any(|mark| above.starts_with(mark));
            if !leads {
                break;
            }
            first -= 1;
        }
        first
    }

    /// The text of line `line`; `None` when there is no such line or the
    /// index does not hold it.
    pub(super) fn line(&self, line: u32) -> Option<&str> {
        self.text.get((line as usize).checked_sub(1)?)?.as_deref()
    }

    /// Whether the whole file is shown for any of its symbols.
    fn is_small(&self) -> bool {
        self.state != SourceState::FromIndex
            && self
                .text
                .iter()
                .flatten()
                .map(|l| l.len() + 1)
                .sum::<usize>()
                <= SMALL_FILE_CHARS
    }

    /// Whether `shown` is every line of the file, and none of them is cut.
    pub(super) fn is_whole(&self, shown: &[Lines]) -> bool {
        matches!(shown, [all] if all.start == 1 && all.end as usize == self.text.len())
            && self.state != SourceState::FromIndex
            && self.text.iter().flatten().all(|line| !is_cut(line))
    }
}

/// `parts` without the lines `cut`.
fn without(parts: Vec<Lines>, cut: Lines) -> Vec<Lines> {
    parts
        .into_iter()
        .flat_map(|part| {
            let before = (part.start < cut.start)
                .then(|| Lines::new(part.start, part.end.min(cut.start - 1)));
            let after =
                (part.end > cut.end).then(|| Lines::new(part.start.max(cut.end + 1), part.end));
            [before, after]
        })
        .flatten()
        .collect()
}

/// Whether `line` is too long to be quoted whole.
pub(super) fn is_cut(line: &str) -> bool {
    crate::text::prefix_chars(line, MAX_LINE_CHARS).len() < line.len()
}

/// A line of Python without its strings and its comment. A string over
/// several lines is not recognized as one.
fn python_code(line: &str) -> String {
    let mut code = String::new();
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(_) if c == '\\' => {
                chars.next();
            }
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '#' => break,
            None => code.push(c),
        }
    }
    code
}

fn language_of(path: &str) -> Option<SourceLanguage> {
    SourceLanguage::from_extension(Path::new(path).extension()?.to_str()?)
}

fn parser_of(language: SourceLanguage) -> Option<SourceParser> {
    let mut parser = SourceParser::new(language).ok()?;
    parser.set_timeout(Some(PARSE_TIMEOUT));
    Some(parser)
}

/// What `text`, the file at `path`, defines and where the `indexed` symbols
/// are in it; `None` when it cannot be parsed.
///
/// The second of the `extractors` finds more of the symbols as they were
/// analyzed when the index is older than the project's choice of the first.
fn locate(
    indexed: &[&CodeSymbol],
    text: &str,
    path: &str,
    language: SourceLanguage,
    extractors: [Extractor; 2],
) -> Option<(Vec<Definition>, FxHashMap<String, Located>)> {
    let locate_by = |extract: Extractor| {
        let parsed = extract(&mut parser_of(language)?, text).ok()?;
        let parsed = crate::parser::with_routes_of(path, parsed);
        let mut now = crate::parser::to_code_symbols(&parsed.symbols, path, "");
        now.retain(|symbol| is_code_definition(&symbol.kind));
        let located = pair_up(indexed, &now);
        let known = located.values().filter(|found| found.as_analyzed).count();
        Some((known, definitions_of(&now), located))
    };
    let mut found = locate_by(extractors[0])?;
    if found.0 < indexed.len() {
        let other = locate_by(extractors[1]).filter(|other| other.0 > found.0);
        found = other.unwrap_or(found);
    }
    let (_, definitions, mut located) = found;
    located.extend(unknown_to_parser(indexed, &located, text, language));
    Some((definitions, located))
}

fn definitions_of<'s>(symbols: impl IntoIterator<Item = &'s CodeSymbol>) -> Vec<Definition> {
    symbols
        .into_iter()
        .map(|symbol| Definition {
            name: symbol.name.clone(),
            qualified_name: symbol.qualified_name.clone(),
            kind: symbol.kind.clone(),
            lines: lines_of(symbol),
        })
        .collect()
}

fn lines_of(symbol: &CodeSymbol) -> Lines {
    Lines::new(symbol.start_line, symbol.end_line)
}

/// All of `indexed` where the analysis found them.
fn as_analyzed(indexed: &[&CodeSymbol]) -> FxHashMap<String, Located> {
    indexed
        .iter()
        .map(|symbol| {
            let located = Located {
                lines: lines_of(symbol),
                as_analyzed: true,
            };
            (symbol.uid.clone(), located)
        })
        .collect()
}

/// Finds the symbols of the index among the definitions a file has `now`.
///
/// Several can have one name (overloads, the `from` of each `impl From`):
/// those with the same text belong together, then those with the same
/// signature, then the others in their order. Then come the members of a type
/// that was renamed, whose bodies read as before, and last what became another
/// kind of thing (an interface a class). Each definition is one symbol at
/// most, so an overload that was removed is not taken for its neighbor.
fn pair_up(indexed: &[&CodeSymbol], now: &[CodeSymbol]) -> FxHashMap<String, Located> {
    /// What two definitions that are the same symbol have in common.
    type Traits = fn(&CodeSymbol) -> [String; 3];
    fn common(name: &str, kind: impl ToString, text: &str) -> [String; 3] {
        [name.to_string(), kind.to_string(), text.to_string()]
    }
    let traits: [Traits; 5] = [
        |s| common(&s.qualified_name, &s.kind, &s.content),
        |s| common(&s.qualified_name, &s.kind, &s.signature),
        |s| common(&s.qualified_name, &s.kind, ""),
        |s| common(&s.name, &s.kind, body(s)),
        // A variable can have the name of a function that is gone.
        |s| common(&s.qualified_name, is_value(&s.kind), ""),
    ];
    let mut located = FxHashMap::default();
    let mut taken = vec![false; now.len()];
    for key in traits {
        let mut free: FxHashMap<_, VecDeque<usize>> = FxHashMap::default();
        for (i, definition) in now.iter().enumerate().filter(|(i, _)| !taken[*i]) {
            free.entry(key(definition)).or_default().push_back(i);
        }
        for symbol in indexed {
            if located.contains_key(&symbol.uid) {
                continue;
            }
            if let Some(i) = free.get_mut(&key(symbol)).and_then(VecDeque::pop_front) {
                taken[i] = true;
                let found = Located {
                    lines: lines_of(&now[i]),
                    as_analyzed: now[i].content == symbol.content,
                };
                located.insert(symbol.uid.clone(), found);
            }
        }
    }
    located
}

fn is_value(kind: &SymbolKind) -> bool {
    matches!(kind, SymbolKind::Variable | SymbolKind::Constant)
}

/// The text of a definition behind its signature, which can name its type;
/// all of it when it has no body.
fn body(symbol: &CodeSymbol) -> &str {
    let behind = symbol.content.strip_prefix(&symbol.signature);
    behind
        .filter(|body| !body.trim().is_empty())
        .unwrap_or(&symbol.content)
}

/// Those of `indexed` that are not among the `known` symbols, but whose text
/// is in the file all the same. The parser does not know what another version
/// of it recorded, nor what stands behind a quote or a bracket that is not
/// closed. Code in a comment or a string reads as before too, but defines
/// nothing.
fn unknown_to_parser(
    indexed: &[&CodeSymbol],
    known: &FxHashMap<String, Located>,
    text: &str,
    language: SourceLanguage,
) -> Vec<(String, Located)> {
    let is_missing = |symbol: &&CodeSymbol| !known.contains_key(&symbol.uid);
    let mut missing: Vec<&CodeSymbol> = indexed.iter().copied().filter(is_missing).collect();
    if missing.is_empty() {
        return Vec::new();
    }
    // With a syntax error in the file nothing says which of it is a string.
    let prose = parser_of(language)
        .and_then(|mut parser| parser.comments_and_strings(text))
        .unwrap_or_default();
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let point = |at: usize| {
        let row = starts.partition_point(|&start| start <= at) - 1;
        Point::new(row, at - starts[row])
    };
    // For each line a symbol starts on now, the line it started on then. Where
    // another symbol is, only one that shared its line can be too, however
    // much it reads the same.
    let mut taken: FxHashMap<u32, u32> = indexed
        .iter()
        .filter_map(|symbol| Some((known.get(&symbol.uid)?.lines.start, symbol.start_line)))
        .collect();
    // Symbols that read the same are found in the order they were in.
    missing.sort_by_key(|symbol| symbol.start_line);
    let mut from = 0;
    let mut found = Vec::new();
    for symbol in missing {
        let content = symbol.content.as_str();
        let is_symbol = |at: usize| {
            let (start, end) = (point(at), point(at + content.len()));
            let line = taken.get(&(start.row as u32 + 1));
            line.is_none_or(|line| *line == symbol.start_line)
                && !prose.iter().any(|p| p.start <= start && end <= p.end)
        };
        let behind = words_at(text, content, from);
        let before = words_at(text, content, 0).take_while(|at| *at < from);
        let Some(at) = behind.chain(before).find(|at| is_symbol(*at)) else {
            continue;
        };
        from = at;
        let first = point(at).row as u32 + 1;
        taken.insert(first, symbol.start_line);
        let last = first + symbol.end_line.saturating_sub(symbol.start_line);
        let located = Located {
            lines: Lines::new(first, last),
            as_analyzed: true,
        };
        found.push((symbol.uid.clone(), located));
    }
    found
}

/// Where `text` says `words`, from `from` on, and not as a part of longer
/// words.
fn words_at<'t>(text: &'t str, words: &'t str, from: usize) -> impl Iterator<Item = usize> + 't {
    let joins = |a: Option<char>, b: Option<char>| {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        a.is_some_and(is_word) && b.is_some_and(is_word)
    };
    let found = text[from..]
        .match_indices(words)
        .filter(|_| !words.is_empty());
    found.map(move |(at, _)| from + at).filter(move |at| {
        let (before, rest) = text.split_at(*at);
        !joins(before.chars().next_back(), words.chars().next())
            && !joins(
                words.chars().next_back(),
                rest[words.len()..].chars().next(),
            )
    })
}

/// Whether the text of `symbol` still stands at its lines.
fn is_in_place(symbol: &CodeSymbol, lines: &[&str]) -> bool {
    let row = (symbol.start_line as usize).max(1) - 1;
    let content: Vec<&str> = symbol.content.lines().collect();
    // The first and the last line can hold text around the symbol.
    let first = content.first().copied().unwrap_or("");
    let is_first = lines.get(row).is_some_and(|line| line.contains(first));
    let Some((last, between)) = content.get(1..).and_then(<[&str]>::split_last) else {
        return is_first;
    };
    let last_row = row + between.len() + 1;
    is_first
        && lines.get(row + 1..last_row) == Some(between)
        && lines
            .get(last_row)
            .is_some_and(|line| line.starts_with(last))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Files by path.
    struct Texts(HashMap<&'static str, String>);

    impl SourceFiles for Texts {
        fn read(&self, path: &str) -> PresentFile {
            match self.0.get(path) {
                Some(text) => PresentFile::Text(text.clone()),
                None => PresentFile::Unreadable,
            }
        }
    }

    fn analyzed(path: &str, text: &str) -> Vec<CodeSymbol> {
        let extension = path.rsplit('.').next().unwrap();
        let mut parser =
            SourceParser::new(SourceLanguage::from_extension(extension).unwrap()).unwrap();
        let parsed = crate::parser::with_routes_of(path, parser.parse(text).unwrap());
        crate::parser::to_code_symbols(&parsed.symbols, path, "repo")
    }

    fn open(path: &'static str, before: &str, now: Option<&str>) -> (OpenFile, Vec<CodeSymbol>) {
        let symbols = analyzed(path, before);
        let files = Texts(
            now.map(|text| (path, text.to_string()))
                .into_iter()
                .collect(),
        );
        (opened(path, &symbols, &files), symbols)
    }

    fn opened(path: &str, symbols: &[CodeSymbol], files: &dyn SourceFiles) -> OpenFile {
        let indexed: Vec<&CodeSymbol> = symbols.iter().collect();
        OpenFile::open(path, &indexed, files, extractors(files))
    }

    fn named<'a>(symbols: &'a [CodeSymbol], name: &str) -> &'a CodeSymbol {
        symbols.iter().find(|s| s.qualified_name == name).unwrap()
    }

    fn lines_of(file: &OpenFile, symbols: &[CodeSymbol], name: &str) -> Option<Lines> {
        Some(file.find(named(symbols, name))?.lines)
    }

    /// The first characters of the quoted lines, `|` between parts.
    fn quote(file: &OpenFile, parts: &[Lines]) -> String {
        let part = |lines: &Lines| -> String {
            (lines.start..=lines.end)
                .filter_map(|line| file.line(line))
                .map(|text| text.trim().chars().take(12).collect::<String>())
                .collect::<Vec<_>>()
                .join(";")
        };
        parts.iter().map(part).collect::<Vec<_>>().join("|")
    }

    const TWO: &str = "function one() {\n  return 1;\n}\n\nfunction two() {\n  return 2;\n}\n";

    #[test]
    fn an_unchanged_file_is_quoted_as_indexed() {
        let (file, symbols) = open("a.ts", TWO, Some(TWO));
        assert_eq!(file.state, SourceState::Current);
        assert_eq!(lines_of(&file, &symbols, "two"), Some(Lines::new(5, 7)));
    }

    /// The place of a file decides about its routes, also when it is read
    /// again.
    #[test]
    fn an_unchanged_file_has_the_routes_it_was_indexed_with() {
        let server = "app.get('/users', (c) => c.text('ok'));\nfunction one() {}\n";
        for (path, text, routes) in [
            ("src/app.ts", server, 1),
            ("src/app.test.ts", server, 0),
            ("app/api/users/route.ts", "export function GET() {}\n", 1),
        ] {
            let (file, symbols) = open(path, text, Some(text));
            let found = symbols.iter().filter(|s| s.kind == SymbolKind::Route);
            assert_eq!(found.count(), routes, "{path}");
            assert_eq!(file.state, SourceState::Current, "{path}");
        }
    }

    #[test]
    fn a_moved_function_is_found_where_it_is_now() {
        let now = format!("// a new first line\nimport x from 'x';\n{TWO}");
        let (file, symbols) = open("a.ts", TWO, Some(&now));
        assert_eq!(file.state, SourceState::ChangedSinceAnalysis);
        let two = file.find(named(&symbols, "two")).unwrap();
        assert_eq!((two.lines, two.as_analyzed), (Lines::new(7, 9), true));
        assert_eq!(file.line(7), Some("function two() {"));
    }

    #[test]
    fn a_function_that_is_gone_is_not_quoted() {
        let now = "function one() {\n  return 1;\n}\n\nfunction three() {\n  return 2;\n}\n";
        let (file, symbols) = open("a.ts", TWO, Some(now));
        assert_eq!(file.find(named(&symbols, "two")), None);
        assert!(file.find(named(&symbols, "one")).is_some());
        // A file that no longer parses as code has nothing either.
        let (file, symbols) = open("a.ts", TWO, Some("\u{0}\u{0}"));
        assert_eq!(file.find(named(&symbols, "one")), None);
    }

    #[test]
    fn a_deleted_file_defines_nothing() {
        struct Deleted;
        impl SourceFiles for Deleted {
            fn read(&self, _: &str) -> PresentFile {
                PresentFile::Missing
            }
        }
        let symbols = analyzed("a.ts", TWO);
        for path in ["a.ts", "a.ipynb", "a.unknown"] {
            let file = opened(path, &symbols, &Deleted);
            assert_eq!(file.find(&symbols[0]), None, "{path}");
        }
    }

    #[test]
    fn a_name_that_grew_is_another_name() {
        // The old text is part of the new line each time.
        for (path, before, now, name) in [
            (
                "a.go",
                "package a\n\ntype Config struct {\n\tA int\n}\n",
                "package a\n\ntype ServerConfig struct {\n\tA int\n}\n",
                "Config",
            ),
            (
                "a.ts",
                "class A {\n  mountPanel() {\n    return 1;\n  }\n}\n",
                "class A {\n  unmountPanel() {\n    return 1;\n  }\n}\n",
                "A.mountPanel",
            ),
        ] {
            let (file, symbols) = open(path, before, Some(now));
            assert_eq!(file.state, SourceState::ChangedSinceAnalysis, "{path}");
            assert_eq!(file.find(named(&symbols, name)), None, "{path}");
        }
    }

    #[test]
    fn the_members_of_a_renamed_type_have_its_new_name() {
        let member = "  get(id) {\n    return id;\n  }\n";
        for (path, before, now, name, name_now) in [
            (
                "a.ts",
                format!("class Store {{\n{member}}}\n"),
                format!("class SessionStore {{\n{member}}}\n"),
                "Store.get",
                "SessionStore.get",
            ),
            (
                "a.rs",
                "impl Handler for Session {\n    fn run(&self) {}\n}\n".to_string(),
                "impl Handler for Connection {\n    fn run(&self) {}\n}\n".to_string(),
                "Session.run",
                "Connection.run",
            ),
            (
                "a.go",
                "package a\nfunc (s *Server) Get() int {\n\treturn 1\n}\n".to_string(),
                "package a\nfunc (c *Client) Get() int {\n\treturn 1\n}\n".to_string(),
                "Server.Get",
                "Client.Get",
            ),
        ] {
            let (file, symbols) = open(path, &before, Some(&now));
            let symbol = named(&symbols, name);
            assert_eq!(file.find(symbol).unwrap().lines.start, 2, "{path}");
            assert_eq!(file.qualified_name(symbol), name_now);
        }
        // Behind a syntax error the parser sees the member without its type.
        let broken = format!("const x = `\nclass Store {{\n{member}}}\n");
        let before = format!("const x = 1;\nclass Store {{\n{member}}}\n");
        let (file, symbols) = open("a.ts", &before, Some(&broken));
        let get = named(&symbols, "Store.get");
        assert_eq!(file.find(get).unwrap().lines.start, 3);
        assert_eq!(file.qualified_name(get), "Store.get");
        // Another type has a member of this name, and always had.
        let two = format!("class Store {{\n{member}}}\nclass Cache {{\n{member}}}\n");
        let one = format!("class Cache {{\n{member}}}\n");
        let (file, symbols) = open("a.ts", &two, Some(&one));
        assert_eq!(file.find(named(&symbols, "Store.get")), None);
        assert_eq!(lines_of(&file, &symbols, "Cache.get").unwrap().start, 2);
    }

    #[test]
    fn a_variable_does_not_take_the_place_of_a_function() {
        let before = "function session() {\n  return 1;\n}\n";
        let now = "import { session as openSession } from './session';\nfunction open() {\n  const session = openSession();\n  return session;\n}\n";
        let (file, symbols) = open("a.ts", before, Some(now));
        assert_eq!(file.find(named(&symbols, "session")), None);
        // But a function can be kept in a constant.
        let (file, symbols) = open("a.ts", before, Some("\nconst session = () => 1;\n"));
        assert_eq!(lines_of(&file, &symbols, "session"), Some(Lines::new(2, 2)));
    }

    #[test]
    fn a_new_definition_is_a_change() {
        let now = format!("{TWO}\nfunction three() {{}}\n");
        let (file, symbols) = open("a.ts", TWO, Some(&now));
        assert_eq!(file.state, SourceState::ChangedSinceAnalysis);
        let two = file.find(named(&symbols, "two")).unwrap();
        assert_eq!((two.lines, two.as_analyzed), (Lines::new(5, 7), true));
    }

    const CONVERSIONS: &str = "impl From<A> for E {
    fn from(a: A) -> Self { E::A(a) }
}
impl From<B> for E {
    fn from(b: B) -> Self { E::B(b) }
}
impl From<C> for E {
    fn from(c: C) -> Self { E::C(c) }
}
";

    /// Where the `from` of A, B and C are.
    fn conversions(now: &str) -> Vec<Option<u32>> {
        let (file, symbols) = open("a.rs", CONVERSIONS, Some(now));
        let from = symbols.iter().filter(|s| s.qualified_name == "E.from");
        from.map(|s| file.find(s).map(|found| found.lines.start))
            .collect()
    }

    #[test]
    fn each_of_several_namesakes_is_found_where_it_is() {
        assert_eq!(conversions(CONVERSIONS), [Some(2), Some(5), Some(8)]);
        // A new line above all, and the body of the second changed.
        let now = format!("\n{CONVERSIONS}").replace("E::B(b)", "E::B(b.into())");
        assert_eq!(conversions(&now), [Some(3), Some(6), Some(9)]);
        // The first is gone; the others move up.
        let now: String = CONVERSIONS.split_inclusive('\n').skip(3).collect();
        assert_eq!(conversions(&now), [None, Some(2), Some(5)]);
        // A new one before them.
        let now = format!(
            "impl From<N> for E {{\n    fn from(n: N) -> Self {{ E::N(n) }}\n}}\n{CONVERSIONS}"
        );
        assert_eq!(conversions(&now), [Some(5), Some(8), Some(11)]);
    }

    /// The file at `path` with the text `now` and the symbols of an index
    /// that the extractor of `analysis.use_dsl` made of `before`.
    fn open_dsl(
        path: &'static str,
        before: &str,
        now: &str,
        config: &str,
    ) -> (OpenFile, Vec<CodeSymbol>) {
        let mut parser = SourceParser::new(language_of(path).unwrap()).unwrap();
        let parsed = parser.parse_with_dsl(before).unwrap();
        let mut symbols = crate::parser::to_code_symbols(&parsed.symbols, path, "repo");
        symbols.retain(|symbol| is_code_definition(&symbol.kind));
        assert!(!symbols.is_empty());
        let files = Texts(HashMap::from([
            (path, now.to_string()),
            (CONFIG_FILENAME, config.to_string()),
        ]));
        (opened(path, &symbols, &files), symbols)
    }

    #[test]
    fn a_file_is_read_with_the_extractor_that_analyzed_it() {
        // Its rules name a method of Go without its type, and do not know
        // the function in a constant.
        const GO: &str = "package a\n\ntype Server struct {\n\tA int\n}\n\nfunc (s *Server) Get() int {\n\treturn s.A\n}\n";
        const ARROW: &str = "const one = () => 1;\nfunction two() {\n  return 2;\n}\n";
        let turned_on = "[analysis]\nuse_dsl = true\n";
        for (path, text) in [("a.go", GO), ("a.ts", ARROW)] {
            let (file, symbols) = open_dsl(path, text, text, turned_on);
            assert_eq!(file.state, SourceState::Current, "{path}");
            // It was turned off since, and the text moved.
            for config in [turned_on, "", "no config"] {
                let (file, _) = open_dsl(path, text, &format!("\n{text}"), config);
                assert_eq!(file.state, SourceState::ChangedSinceAnalysis, "{path}");
                let known = file.located.values().filter(|now| now.as_analyzed);
                assert_eq!(known.count(), symbols.len(), "{path}, {config}");
            }
        }
    }

    #[test]
    fn code_in_a_comment_is_no_definition() {
        let two = "function two() {\n  return 2;\n}\n";
        // Each time `one` stands at its lines as it did.
        for (path, before, now, name) in [
            (
                "a.ts",
                format!("\nfunction one() {{\n  return 1;\n}}\n\n{two}"),
                format!("/*\nfunction one() {{\n  return 1;\n}}\n*/\n{two}"),
                "one",
            ),
            (
                "a.ts",
                format!("export const one = () => 1;\n{two}"),
                format!("// export const one = () => 1;\n{two}"),
                "one",
            ),
            (
                "a.py",
                "\ndef one():\n    return 1\n\ndef two():\n    return 2\n".to_string(),
                "\"\"\"\ndef one():\n    return 1\n\"\"\"\ndef two():\n    return 2\n".to_string(),
                "one",
            ),
        ] {
            let (file, symbols) = open(path, &before, Some(&before));
            assert!(file.find(named(&symbols, name)).is_some(), "{before}");
            let (file, symbols) = open(path, &before, Some(&now));
            assert_eq!(file.find(named(&symbols, name)), None, "{now}");
            assert!(file.find(named(&symbols, "two")).is_some(), "{now}");
        }
    }

    /// What an agent leaves behind in the middle of an edit.
    #[test]
    fn what_stands_behind_a_syntax_error_is_not_gone() {
        const LATER: &str = "\nfunction two(id) {\n  return id;\n}\n\nexport const three = () => 1;\n\nfunction four(id) {\n  return `id ${id}`;\n}\n";
        for (one, broken) in [
            (
                "function one() {\n  const sql = '';\n}\n",
                "function one() {\n  const sql = `select;\n}\n",
            ),
            ("function one() {\n}\n", "function one() {\n  if (x) {\n}\n"),
            ("const one = 1;\n", "const one = (\n\n"),
        ] {
            let (file, symbols) = open(
                "a.ts",
                &format!("{one}{LATER}"),
                Some(&format!("{broken}{LATER}")),
            );
            assert_eq!(file.state, SourceState::ChangedSinceAnalysis);
            for name in ["two", "three", "four"] {
                let symbol = named(&symbols, name);
                let now = file
                    .find(symbol)
                    .unwrap_or_else(|| panic!("{name} behind {broken}"));
                assert!(
                    file.line(now.lines.start).unwrap().contains(name),
                    "{broken}"
                );
                assert_eq!(
                    now.lines.count(),
                    Lines::new(symbol.start_line, symbol.end_line).count()
                );
            }
        }
    }

    #[test]
    fn namesakes_behind_a_syntax_error_keep_their_order() {
        let classes: String = ["A", "B", "C"]
            .map(|name| {
                format!("class {name} {{\n  size() {{\n    return this.all.length;\n  }}\n}}\n")
            })
            .concat();
        let (file, symbols) = open(
            "a.ts",
            &format!("const x = 1;\n{classes}"),
            Some(&format!("const x = `\n\n{classes}")),
        );
        let starts = ["A.size", "B.size", "C.size"]
            .map(|name| Some(file.find(named(&symbols, name))?.lines.start));
        assert_eq!(starts, [Some(4), Some(9), Some(14)]);
    }

    #[test]
    fn words_are_not_found_in_longer_ones() {
        let at = |text: &str, words: &str| words_at(text, words, 0).collect::<Vec<_>>();
        assert_eq!(at("remount() mount() mount()", "mount()"), [10, 18]);
        assert_eq!(at("const a = 10; const a = 1;", "const a = 1"), [14]);
        assert_eq!(at("({a}) {a}", "{a}"), [1, 6]);
        assert!(at("any", "").is_empty());
    }

    #[test]
    fn a_definition_can_become_another_kind_of_thing() {
        for (path, before, now) in [
            (
                "a.ts",
                "interface A {\n  size: number;\n}\n",
                "// Now a class.\nclass A {\n  size = 1;\n}\n",
            ),
            (
                "a.rs",
                "struct A {\n    size: usize,\n}\n",
                "// Now an enum.\nenum A {\n    Size(usize),\n}\n",
            ),
        ] {
            let (file, symbols) = open(path, before, Some(now));
            let found = file.find(named(&symbols, "A")).unwrap();
            assert_eq!((found.lines.start, found.as_analyzed), (2, false), "{path}");
        }
    }

    /// Another version of the parser can have recorded what this one does not.
    #[test]
    fn a_symbol_the_parser_does_not_know_is_where_it_was() {
        let mut symbols = analyzed("a.ts", TWO);
        symbols[0].qualified_name = "module.one".to_string();
        symbols[0].start_line = 2;
        symbols[0].content = "return 1;".to_string();
        let files = Texts(HashMap::from([("a.ts", TWO.to_string())]));
        let file = opened("a.ts", &symbols, &files);
        assert_eq!(file.find(&symbols[0]).unwrap().lines.start, 2);
    }

    /// The lines of its symbols count through its cells.
    #[test]
    fn a_notebook_is_quoted_from_the_index() {
        let symbols = analyzed("a.py", "def load():\n    return 1\n");
        let files = Texts(HashMap::from([("a.ipynb", "{\"cells\": []}".to_string())]));
        let file = opened("a.ipynb", &symbols, &files);
        assert_eq!(file.state, SourceState::FromIndex);
        let load = file.find(&symbols[0]).unwrap();
        assert_eq!(quote(&file, &[load.lines]), "def load():;return 1");
    }

    #[test]
    fn an_unreadable_file_is_quoted_from_the_index() {
        let (file, symbols) = open("a.ts", TWO, None);
        assert_eq!(file.state, SourceState::FromIndex);
        let lines = lines_of(&file, &symbols, "two").unwrap();
        assert_eq!(quote(&file, &[lines]), "function two;return 2;;}");
        assert_eq!(file.line(4), None, "the index does not hold this line");
    }

    #[test]
    fn a_small_file_is_quoted_whole() {
        let text = format!("import x from 'x';\n\n{TWO}");
        let (file, symbols) = open("a.ts", &text, Some(&text));
        let two = named(&symbols, "two");
        let parts = file.excerpt(two, file.find(two).unwrap().lines, |_| false);
        assert!(file.is_whole(&parts), "{parts:?}");
    }

    /// `text` in a file too large to be quoted whole.
    fn in_a_large_file(text: &str) -> String {
        format!("{text}\n// {}\n", "x".repeat(3_000))
    }

    #[test]
    fn a_long_function_is_quoted_where_it_says_something_about_the_question() {
        let body: String = (0..200)
            .map(|i| match i {
                120 => "  expireSessions();\n".to_string(),
                _ => format!("  step({i});\n"),
            })
            .collect();
        let text = in_a_large_file(&format!("/** Runs. */\nfunction run() {{\n{body}}}"));
        let (file, symbols) = open("a.ts", &text, Some(&text));
        let run = named(&symbols, "run");
        let lines = file.find(run).unwrap().lines;
        let parts = file.excerpt(run, lines, |line| line.contains("expire"));
        // Comment and beginning, around line 123, the end.
        assert_eq!(
            parts,
            [
                Lines::new(1, FUNCTION_HEAD_LINES),
                Lines::new(123 - FOCUS_CONTEXT_LINES, 123 + FOCUS_CONTEXT_LINES),
                Lines::new(203, 203),
            ]
        );
    }

    #[test]
    fn a_long_class_is_quoted_as_an_outline() {
        let methods: String = (0..30)
            .map(|i| format!("  m{i}() {{\n    return {i};\n  }}\n"))
            .collect();
        let text = in_a_large_file(&format!("class A {{\n  size = 0;\n{methods}}}"));
        let (file, symbols) = open("a.ts", &text, Some(&text));
        let class = named(&symbols, "A");
        let parts = file.excerpt(class, file.find(class).unwrap().lines, |_| false);
        assert_eq!(parts[0], Lines::new(1, 2));
        assert_eq!(parts.len(), 1 + 30);
        assert_eq!(quote(&file, &parts[1..3]), "m0() {|m1() {");
    }

    #[test]
    fn the_outline_of_a_type_in_another_one_has_its_members() {
        let methods: String = (0..30)
            .map(|i| format!("    int m{i}() {{\n      return {i};\n    }}\n"))
            .collect();
        let inner = in_a_large_file(&format!("  class Inner {{\n{methods}  }}\n}}"));
        let before = format!("class Outer {{\n{inner}");
        for now in [&before, &format!("class Renamed {{\n{inner}")] {
            let (file, symbols) = open("A.java", &before, Some(now));
            let class = named(&symbols, "Outer.Inner");
            let parts = file.excerpt(class, file.find(class).unwrap().lines, |_| false);
            assert_eq!(parts.len(), 1 + 30);
            assert_eq!(quote(&file, &parts[1..3]), "int m0() {|int m1() {");
        }
    }

    #[test]
    fn a_long_docstring_is_cut_after_its_first_paragraph() {
        let text = in_a_large_file(
            "def pop(self, exc=None):\n    \"\"\"Pops the context.\n\n    More.\n    More.\n    More.\n    More.\n    More.\n    \"\"\"\n    return exc",
        )
        .replace("//", "#");
        let (file, symbols) = open("a.py", &text, Some(&text));
        let pop = named(&symbols, "pop");
        let parts = file.excerpt(pop, file.find(pop).unwrap().lines, |_| false);
        assert_eq!(
            quote(&file, &parts),
            "def pop(self;\"\"\"Pops the |\"\"\";return exc"
        );
        // A short one stays whole.
        let text = in_a_large_file(
            "def f():\n    \"\"\"Does it.\n\n    Really.\n    \"\"\"\n    return 1",
        )
        .replace("//", "#");
        let (file, symbols) = open("a.py", &text, Some(&text));
        let f = named(&symbols, "f");
        let parts = file.excerpt(f, file.find(f).unwrap().lines, |_| false);
        assert_eq!(parts.len(), 1);
    }

    /// The parts of the first symbol of a large Python file with `text`.
    fn python_parts(text: &str) -> usize {
        let text = in_a_large_file(text).replace("//", "#");
        let (file, symbols) = open("a.py", &text, Some(&text));
        let lines = file.find(&symbols[0]).unwrap().lines;
        file.excerpt(&symbols[0], lines, |_| false).len()
    }

    #[test]
    fn only_a_docstring_is_cut() {
        let long = "One.\n\n    More.\n    More.\n    More.\n    More.\n    More.\n    ";
        let docstring = format!("    \"\"\"{long}\"\"\"\n    return 1");
        assert_eq!(python_parts(&format!("def f():\n{docstring}")), 2);
        // Brackets in the signature, and in its strings and comments.
        let signature = "def f(\n    a: Dict[str, int] = {},  # (\n    b=\"(:\",\n) -> Dict:\n";
        let commented = format!("{signature}\n    # Why:\n{docstring}");
        assert_eq!(python_parts(&commented), 2);
        // A query is what the function is about.
        let query = format!("    x = 1\n    sql = \"\"\"{long}\"\"\"\n    return sql");
        assert_eq!(python_parts(&format!("def f():\n{query}")), 1);
        let first = format!("    sql = \"\"\"{long}\"\"\"\n    return sql");
        assert_eq!(python_parts(&format!("def f():\n{first}")), 1);
    }

    #[test]
    fn an_outline_shows_the_line_with_the_name_not_the_annotation() {
        let methods: String = (0..20)
            .map(|i| {
                format!("  @Override\n  @Named(\"m{i}\")\n  public int m{i}() {{\n    return {i};\n  }}\n")
            })
            .collect();
        let text = in_a_large_file(&format!(
            "class A {{\n{methods}  @Deprecated int last() {{\n    return last();\n  }}\n}}"
        ));
        let (file, symbols) = open("A.java", &text, Some(&text));
        let class = named(&symbols, "A");
        let parts = file.excerpt(class, file.find(class).unwrap().lines, |_| false);
        assert_eq!(quote(&file, &parts[1..3]), "public int m|public int m");
        let last = parts.last().unwrap();
        assert_eq!(file.line(last.start), Some("  @Deprecated int last() {"));
    }

    #[test]
    fn a_file_with_a_line_that_is_cut_is_not_whole() {
        let text = format!(
            "function one() {{ return \"{}\"; }}\n",
            "x".repeat(MAX_LINE_CHARS)
        );
        let (file, _) = open("a.ts", &text, Some(&text));
        assert!(!file.is_whole(&[Lines::new(1, 1)]));
        let (file, _) = open("a.ts", TWO, Some(TWO));
        assert!(file.is_whole(&[Lines::new(1, 7)]));
    }

    #[test]
    fn lines_can_be_cut_out_of_parts() {
        let cut = Lines::new(5, 8);
        assert_eq!(
            without(vec![Lines::new(1, 10)], cut),
            [Lines::new(1, 4), Lines::new(9, 10)]
        );
        assert_eq!(without(vec![Lines::new(6, 7)], cut), []);
        assert_eq!(
            without(vec![Lines::new(1, 3), Lines::new(7, 9)], cut),
            [Lines::new(1, 3), Lines::new(9, 9)]
        );
    }
}
