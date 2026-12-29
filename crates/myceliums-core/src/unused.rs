//! Functions and methods that nothing uses, the surest first (#251).
//!
//! The graph knows neither a call nor another use of them. That alone proves
//! little: a framework may call them, or the resolver missed the call. Their
//! name says more: if it occurs only where the function is defined, nothing in
//! the project reaches it by name.

use crate::annotations::{annotations_of, metadata_of};
use crate::dispatch::DispatchIndex;
use crate::implicit_use::is_used_by_its_language;
use crate::index_scope::IndexScope;
use crate::navigation::{is_code_definition, FLOW};
use myceliums_storage::{CodeSymbol, Relationship, SymbolKind};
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
    /// Its decorators, attributes or annotations. Each may hand it on to
    /// something that calls it, as `@app.errorhandler(404)` does.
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
/// and that implement no called method (#190). A function that only calls
/// itself is one of them. Without those that their language uses: constructors,
/// entry points, prototypes, the methods Python itself calls (`__enter__`).
pub fn without_use<'a>(
    symbols: &'a [CodeSymbol],
    relationships: &[Relationship],
) -> Vec<&'a CodeSymbol> {
    let mut used: HashSet<&str> = relationships
        .iter()
        .filter(|r| FLOW.contains(&r.kind) && r.source_uid != r.target_uid)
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
        .filter(|s| !used.contains(s.uid.as_str()) && !is_used_by_its_language(s))
        .collect()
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
        for symbol in symbols.iter().filter(|s| is_defined_by_name(s)) {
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
            decorators: annotations_of(symbol),
            mentions: word_of(&symbol.name)
                .zip(mentions.as_ref())
                .map(|(word, mentions)| mentions.get(word).copied().unwrap_or(0)),
        })
        .collect();
    ranked.sort_by_key(Unused::rank);
    ranked
}

/// Whether the place of `symbol` defines its name. A heading in the
/// documentation only mentions what it is about, and so does a route: `GET
/// /users` says that something serves users.
fn is_defined_by_name(symbol: &CodeSymbol) -> bool {
    is_code_definition(&symbol.kind) && symbol.kind != SymbolKind::Route
}

/// How often the doc comment of `symbol` contains `word`: in Go, it begins
/// with the name.
fn in_doc_comment(symbol: &CodeSymbol, word: &str) -> usize {
    let doc = metadata_of(symbol).doc.unwrap_or_default();
    names_in(&doc).filter(|name| *name == word).count()
}

/// The words of `text`: names in any of the languages, without what some allow
/// around them (`valid?`, `#count`).
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|word| !word.is_empty())
}

/// The names that `text` may mention: its words, and in `$total` also `total`.
/// Many languages put a value into a string that way, and `$` begins a name of
/// its own only in some.
fn names_in(text: &str) -> impl Iterator<Item = &str> {
    words(text).flat_map(|word| {
        let after_dollar = word.split('$').skip(1).filter(|name| !name.is_empty());
        std::iter::once(word).chain(after_dollar)
    })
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
        for name in names_in(&text).filter_map(|name| wanted.get(name)) {
            *counts.entry(*name).or_insert(0) += 1;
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

/// Whole projects, as the extractors read them.
#[cfg(test)]
mod project_tests {
    use super::*;
    use crate::Analyzer;
    use myceliums_storage::Store;

    /// What nothing uses in the project with `files`, sorted: the file, the
    /// qualified name, how often other places mention it, and its annotations.
    async fn unused_in(files: &[(&str, &str)]) -> Vec<String> {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        for (path, text) in files {
            std::fs::write(root.join(path), text).unwrap();
        }
        let store = Store::open(&dir.path().join("db"), "unused").await.unwrap();
        let analyzer = Analyzer::new(store, root.clone()).set_skip_embeddings(true);
        analyzer.analyze().await.unwrap();
        let symbols = analyzer.store().get_symbols().await.unwrap();
        let relationships = analyzer.store().get_relationships().await.unwrap();
        let unused = without_use(&symbols, &relationships);
        let mut found: Vec<String> = surest_first(unused, &symbols, &root)
            .iter()
            .map(|unused| {
                let symbol = unused.symbol;
                let mentions = unused.mentions.unwrap();
                let place = format!("{} {} {mentions}", symbol.file_path, symbol.qualified_name);
                std::iter::once(place)
                    .chain(unused.decorators.iter().cloned())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        found.sort();
        found
    }

    /// #273: most of a list were constructors and `main`, and all of them
    /// among the surest.
    #[tokio::test]
    async fn what_a_language_uses_is_not_listed() {
        let found = unused_in(&[
            // Python runs a file from the top: `main` is one name of many.
            ("a.py", "def main():\n    pass\n\n\nclass Cart:\n    def __enter__(self):\n        return self\n"),
            (
                "b.ipynb",
                r#"{"cells": [{"cell_type": "code", "metadata": {}, "outputs": [], "source": ["class Net:\n", "    def __init__(self):\n", "        pass\n", "    def left_b(self):\n", "        pass\n"]}], "metadata": {"language_info": {"name": "python"}}, "nbformat": 4, "nbformat_minor": 5}"#,
            ),
            ("c.ts", "export class Cart {\n  constructor() {}\n  leftC() {}\n}\nfunction constructor() {}\n"),
            ("d.php", "<?php\nclass Cart {\n  function __construct() {}\n  function __TOSTRING() {}\n  function leftD() {}\n}\nfunction __() {}\n"),
            ("e.rb", "class Cart\n  def initialize; end\n  def respond_to_missing?(name, all); end\n  def left_e; end\nend\n"),
            ("f.java", "class Box<T> {\n  Box() {}\n  static void main(String[] a) {}\n  void leftF() {}\n}\n"),
            ("g.kt", "class Holder(val a: Int) {\n  constructor() : this(1) {}\n  init {}\n  fun leftG() {}\n}\nfun main() {}\n"),
            ("h.scala", "class Crate(a: Int) {\n  def this() = this(1)\n  def leftH() = 1\n}\nobject App {\n  def main(a: Array[String]): Unit = {}\n}\n"),
            ("i.cs", "class Bag {\n  public Bag() {}\n  static void Main() {}\n  void LeftI() {}\n}\n"),
            ("j.hpp", "class Tin {\n public:\n  Tin();\n  ~Tin();\n};\nint only_declared(int a,\n                  int b);\n"),
            ("j.cpp", "#include \"j.hpp\"\nTin::Tin() {}\nTin::~Tin() {}\ntemplate <class T>\nTree<T>::Tree() {}\nvoid left_j() {}\n"),
            ("k.h", "int left_k(int a,\n           int b);\n"),
            ("k.c", "int left_k(int a, int b) { return a + b; }\nint main(void) { return 0; }\n"),
            ("l.go", "package main\n\ntype S struct{}\n\nfunc (s S) init() {}\nfunc init() {}\nfunc main() {}\n"),
            ("m.rs", "struct S;\nimpl S {\n    fn main(&self) {}\n}\nfn main() {}\n"),
            ("n.dart", "void main() {}\nvoid leftN() {}\n"),
            ("o.swift", "@main\nstruct Program {\n  init() {}\n  static func main() {}\n  func leftO() {}\n}\n"),
        ])
        .await;
        let names: Vec<&str> = found
            .iter()
            .map(|entry| entry.rsplit_once(' ').unwrap().0)
            .collect();
        assert_eq!(
            names,
            [
                "a.py main",
                "b.ipynb Net.left_b",
                "c.ts Cart.leftC",
                "c.ts constructor",
                "d.php Cart.leftD",
                "d.php __",
                "e.rb Cart.left_e",
                "f.java Box.leftF",
                "g.kt Holder.leftG",
                "h.scala Crate.leftH",
                "i.cs Bag.LeftI",
                "j.cpp left_j",
                "k.c left_k",
                "l.go S.init",
                "m.rs S.main",
                "n.dart leftN",
                "o.swift Program.leftO",
            ]
        );
    }

    /// #273: only those of Python, TypeScript, JavaScript and Rust counted, so
    /// a scheduled job in Java was as sure to be unused as a forgotten one.
    #[tokio::test]
    async fn annotations_of_every_language_are_shown() {
        let found = unused_in(&[
            ("Jobs.java", "class Jobs {\n  @Scheduled(cron = \"0 0 * * * *\")\n  public void sweep() {}\n}\n"),
            ("checks.cs", "class Checks {\n  [Fact]\n  public void Adds() {}\n}\n"),
            ("loops.scala", "object Loops {\n  @inline final def twice(n: Int): Int = { n }\n}\n"),
            ("page.php", "<?php\nclass Page {\n  #[AsListener('x')]\n  public function show() {}\n}\n"),
            ("screen.kt", "@Composable\nfun Screen() {}\n"),
            ("size.cpp", "[[nodiscard]] int size() { return 1; }\n"),
            ("start.c", "__attribute__((constructor)) static void start(void) {}\n"),
            ("view.swift", "class View {\n  @objc private func tapped() {}\n}\n"),
            ("widget.dart", "class Widget {\n  @override\n  String label() { return 'a'; }\n}\n\n@pragma('vm:entry-point')\n// Called by the engine.\nvoid resume() {}\n"),
        ])
        .await;
        assert_eq!(
            found,
            [
                "Jobs.java Jobs.sweep 0 @Scheduled(cron = \"0 0 * * * *\")",
                "checks.cs Checks.Adds 0 [Fact]",
                "loops.scala Loops.twice 0 @inline",
                "page.php Page.show 0 #[AsListener('x')]",
                "screen.kt Screen 0 @Composable",
                "size.cpp size 0 [[nodiscard]]",
                "start.c start 0 __attribute__((constructor))",
                "view.swift View.tapped 0 @objc",
                "widget.dart label 0 @override",
                "widget.dart resume 0 @pragma('vm:entry-point')",
            ]
        );
    }

    /// #273: a heading and a route have the name of what they are about, and
    /// were taken for one more definition of it.
    #[tokio::test]
    async fn headings_routes_and_values_in_a_string_are_mentions() {
        let found = unused_in(&[
            ("guide.md", "# connect\n\nHow to do it.\n"),
            ("store.py", "def connect():\n    pass\n\n\ndef orders():\n    return []\n\n\ndef unnamed():\n    pass\n"),
            ("app.py", "from flask import Flask\n\napp = Flask(__name__)\n\n\n@app.route(\"/orders\")\ndef show():\n    return \"\"\n"),
            ("text.dart", "String first() { return 'a'; }\nString second() { return 'b'; }\nvar text = '$first$second';\n"),
        ])
        .await;
        assert_eq!(
            found,
            [
                "store.py connect 1",
                "store.py orders 1",
                "store.py unnamed 0",
                "text.dart first 1",
                "text.dart second 1",
            ]
        );
    }

    /// #273: a function that calls itself was used, by itself.
    #[tokio::test]
    async fn a_function_does_not_use_itself() {
        let text = "def again(n):\n    return again(n - 1)\n\n\ndef ping():\n    return pong()\n\n\ndef pong():\n    return ping()\n";
        assert_eq!(unused_in(&[("a.py", text)]).await, ["a.py again 1"]);
    }
}
