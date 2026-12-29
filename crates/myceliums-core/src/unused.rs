//! Functions and methods that nothing uses, the surest first (#251).
//!
//! The graph knows neither a call nor another use of them. That alone proves
//! little: a framework may call them, or the resolver missed the call. Their
//! name says more: if it occurs only where the function is defined, nothing in
//! the project reaches it by name.

use crate::dispatch::DispatchIndex;
use crate::index_scope::IndexScope;
use crate::navigation::FLOW;
use myceliums_storage::{CodeSymbol, Relationship, SymbolKind, SymbolMetadata};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Files above this are data. The limit of the analysis would be too low here:
/// a source file it leaves out names functions too.
const MAX_TEXT_BYTES: u64 = 10 * 1024 * 1024;

/// A function or method that nothing is known to use.
#[derive(Debug)]
pub struct Unused<'a> {
    /// The function or method.
    pub symbol: &'a CodeSymbol,
    /// Its decorators or attributes. Each may hand it on to something that
    /// calls it, as `@app.errorhandler(404)` does.
    pub decorators: Vec<String>,
    /// How often its name occurs in the project's files, besides the
    /// definitions of that name and their doc comments. `None` if there are no
    /// files to read, or no word in the name.
    pub mentions: Option<usize>,
}

impl Unused<'_> {
    /// First the functions that nothing in the project reaches by name, then
    /// such methods: a library may call one by a name that only it contains.
    fn rank(&self) -> u8 {
        if self.mentions != Some(0) || !self.decorators.is_empty() {
            2
        } else {
            u8::from(self.symbol.kind == SymbolKind::Method)
        }
    }
}

/// The functions and methods that nothing calls or uses without a call (#220)
/// and that implement no called method (#190). Without the methods that Python
/// itself calls (`__enter__`).
pub fn without_use<'a>(
    symbols: &'a [CodeSymbol],
    relationships: &[Relationship],
) -> Vec<&'a CodeSymbol> {
    let mut used: HashSet<&str> = relationships
        .iter()
        .filter(|r| FLOW.contains(&r.kind))
        .map(|r| r.target_uid.as_str())
        .collect();
    let dispatch = DispatchIndex::new(relationships);
    let dispatched: Vec<&str> = used
        .iter()
        .flat_map(|uid| dispatch.implementations(uid).iter().map(|o| o.other))
        .collect();
    used.extend(dispatched);
    symbols
        .iter()
        .filter(|s| matches!(s.kind, SymbolKind::Function | SymbolKind::Method))
        .filter(|s| !used.contains(s.uid.as_str()) && !is_called_by_python(s))
        .collect()
}

fn is_called_by_python(symbol: &CodeSymbol) -> bool {
    symbol.name.len() > 4
        && symbol.name.starts_with("__")
        && symbol.name.ends_with("__")
        && symbol.file_path.ends_with(".py")
}

/// `unused`, which are some of the project's `symbols`, with what the files
/// under `root` say about their names. The surest first, and otherwise in the
/// order given.
pub fn surest_first<'a>(
    unused: Vec<&'a CodeSymbol>,
    symbols: &[CodeSymbol],
    root: &Path,
) -> Vec<Unused<'a>> {
    let words: HashSet<&str> = unused.iter().filter_map(|s| word_of(&s.name)).collect();
    let mentions = root.is_dir().then(|| {
        let mut mentions = occurrences(root, &words);
        for symbol in symbols {
            let Some(word) = word_of(&symbol.name) else {
                continue;
            };
            if let Some(count) = mentions.get_mut(word) {
                *count = count.saturating_sub(1 + in_doc_comment(symbol, word));
            }
        }
        mentions
    });
    let mut ranked: Vec<Unused> = unused
        .into_iter()
        .map(|symbol| Unused {
            symbol,
            decorators: metadata_of(symbol).decorators,
            mentions: word_of(&symbol.name)
                .zip(mentions.as_ref())
                .map(|(word, mentions)| mentions.get(word).copied().unwrap_or(0)),
        })
        .collect();
    ranked.sort_by_key(Unused::rank);
    ranked
}

fn metadata_of(symbol: &CodeSymbol) -> SymbolMetadata {
    let json = symbol.metadata.as_deref();
    json.and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default()
}

/// How often the doc comment of `symbol` contains `word`: in Go, it begins
/// with the name.
fn in_doc_comment(symbol: &CodeSymbol, word: &str) -> usize {
    let doc = metadata_of(symbol).doc.unwrap_or_default();
    words(&doc).filter(|w| *w == word).count()
}

/// The words of `text`: names in any of the languages, without what some allow
/// around them (`valid?`, `#count`).
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|word| !word.is_empty())
}

/// The longest word of a name. It occurs at least as often as the name, so
/// `valid?` is no surer than `valid`. `None` for an operator.
fn word_of(name: &str) -> Option<&str> {
    words(name).max_by_key(|word| word.len())
}

/// How often each of `wanted` occurs in the text files under `root`.
fn occurrences<'a>(root: &Path, wanted: &HashSet<&'a str>) -> HashMap<&'a str, usize> {
    let files: Vec<_> = IndexScope::walk(root)
        .flatten()
        .filter(|entry| entry.file_type().is_file())
        .filter(|entry| {
            let size = entry.metadata().map(|metadata| metadata.len());
            size.is_ok_and(|size| size <= MAX_TEXT_BYTES)
        })
        .collect();
    let in_file = |entry: &walkdir::DirEntry| {
        let mut counts = HashMap::new();
        // An image or a program is no text, and names nothing.
        let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
        for word in words(&text).filter_map(|word| wanted.get(word)) {
            *counts.entry(*word).or_insert(0) += 1;
        }
        counts
    };
    files
        .par_iter()
        .map(in_file)
        .reduce(HashMap::new, |mut all, counts| {
            for (word, count) in counts {
                *all.entry(word).or_insert(0) += count;
            }
            all
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn function(name: &str, metadata: Option<&str>) -> CodeSymbol {
        CodeSymbol {
            uid: name.to_string(),
            name: name.to_string(),
            qualified_name: name.to_string(),
            kind: SymbolKind::Function,
            file_path: "a.go".to_string(),
            start_line: 1,
            end_line: 1,
            signature: String::new(),
            content: String::new(),
            repo_id: "test".to_string(),
            metadata: metadata.map(str::to_string),
        }
    }

    #[test]
    fn what_no_file_mentions_comes_first() {
        let project = tempfile::tempdir().unwrap();
        let write = |file: &str, text: &str| {
            std::fs::write(project.path().join(file), text).unwrap();
        };
        write(
            "a.go",
            "// Lost does nothing.\nfunc Lost() {}\nfunc Listed() {}\nfunc Hook() {}\nfunc valid?() {}\nfunc (c Cookie) Header() {}\n",
        );
        write("routes.yaml", "- handler: Listed\n");
        write("b.rb", "puts valid\n");
        let symbols = [
            function("Listed", None),
            function("Hook", Some(r#"{"decorators":["@on(1)"]}"#)),
            function("valid?", None),
            function("+", None),
            CodeSymbol {
                kind: SymbolKind::Method,
                ..function("Header", None)
            },
            function("Lost", Some(r#"{"doc":"Lost does nothing."}"#)),
        ];
        let ranked = surest_first(symbols.iter().collect(), &symbols, project.path());
        let found: Vec<_> = ranked
            .iter()
            .map(|u| (u.symbol.name.as_str(), u.mentions))
            .collect();
        assert_eq!(
            found,
            [
                ("Lost", Some(0)),
                ("Header", Some(0)),
                ("Listed", Some(1)),
                ("Hook", Some(0)),
                ("valid?", Some(1)),
                ("+", None),
            ]
        );
    }

    #[test]
    fn a_project_that_is_gone_says_nothing_about_names() {
        let symbols = [function("Lost", None)];
        let ranked = surest_first(symbols.iter().collect(), &symbols, Path::new("/nowhere"));
        assert_eq!(ranked[0].mentions, None);
    }
}
