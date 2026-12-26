//! What a compiler says the names in a project refer to (#219).
//!
//! The [call resolver](crate::resolver) follows scopes, imports and declared
//! types. Overloads, generics and inferred types need a type checker, and for
//! many languages one has already looked: [SCIP](https://github.com/scip-code/scip)
//! is the format in which indexers built on compilers (scip-typescript,
//! scip-python, scip-go, scip-java, rust-analyzer, …) write down, for every
//! name in every file, which definition it refers to. [`ScipNames`] reads such
//! files; the resolver asks it about a call before it looks for itself.
//!
//! An index is a snapshot, and nothing in it says of what. So it is used file
//! by file, and only for a file that still has a whole word wherever the index
//! has a name. A changed file is resolved as if there were no index, and
//! [`ScipReport`] names it. A name that is not what its symbol is called, as an
//! alias is not, counts only when the file calls the symbol so twice: when it
//! imports it and uses it.
//!
//! Myceliums never runs an indexer.

mod document;
mod symbol;
#[cfg(test)]
pub(crate) mod test_index;
mod wire;

use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::parser::NamePosition;
use document::Occurrence;
use wire::Fields;

/// A place in the project that defines something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Definition {
    pub file: String,
    /// The line of its name, from 1.
    pub line: u32,
    pub name: String,
    /// Whether nothing outside its file can see it: a parameter, a variable or
    /// a function in a function.
    pub is_local: bool,
}

/// What a name refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Meaning<'a> {
    /// These definitions of the project; several for a member of a union type,
    /// for overloads, or when it depends on a condition.
    Defined(Vec<&'a Definition>),
    /// Something of this package, which is not the project's.
    Library(&'a str),
}

/// What became of the SCIP indexes of an analysis.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScipReport {
    /// The files whose names an index explains.
    pub files: Vec<String>,
    /// Files that are no longer what was indexed. Their calls are resolved
    /// without the index.
    pub changed: Vec<String>,
    /// Files of the indexes that are not part of the analysis.
    pub foreign: usize,
    /// Indexes that were not used, and why.
    pub unusable: Vec<(PathBuf, String)>,
}

impl ScipReport {
    /// `names of 83 files; 2 changed since they were indexed: a.py, b.py`,
    /// for one line of output. `None` for an analysis without SCIP indexes.
    pub fn summary(&self) -> Option<String> {
        const NAMED: usize = 5;
        if *self == Self::default() {
            return None;
        }
        let files = self.files.len();
        let mut parts = vec![format!(
            "names of {files} file{}",
            if files == 1 { "" } else { "s" }
        )];
        if !self.changed.is_empty() {
            let mut files = self.changed[..self.changed.len().min(NAMED)].join(", ");
            if self.changed.len() > NAMED {
                files.push_str(", …");
            }
            parts.push(format!(
                "{} changed since they were indexed, resolved without it: {files}",
                self.changed.len()
            ));
        }
        if self.foreign > 0 {
            parts.push(format!("{} not part of the analysis", self.foreign));
        }
        for (index, reason) in &self.unusable {
            parts.push(format!("{} not used: {reason}", index.display()));
        }
        Some(parts.join("; "))
    }
}

/// The names of a project's files, and what they refer to, as SCIP indexes
/// have them.
#[derive(Debug, Default)]
pub struct ScipNames {
    files: FxHashMap<String, Vec<Name>>,
    symbols: Vec<Symbol>,
    ids: FxHashMap<Box<str>, usize>,
    /// The packages the project itself defines something of.
    own_packages: FxHashSet<Box<str>>,
    report: ScipReport,
}

/// How many definitions of one symbol are kept. scip-python has one symbol for
/// all functions of a name in the functions of a file; nothing has thousands.
const MAX_DEFINITIONS: usize = 256;

/// A name in a file.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Name {
    at: NamePosition,
    symbol: usize,
}

#[derive(Debug)]
struct Symbol {
    /// `None` for one that only its own file can see.
    package: Option<Box<str>>,
    definitions: Vec<Definition>,
}

impl ScipNames {
    /// Reads the SCIP files `indexes` for the project in `root`. `source`
    /// gives the text of a file of the analysis, by its path below `root`. An
    /// index that cannot be read is left out, and so is a file of it that has
    /// changed: see [`report`](Self::report).
    pub fn read<'s>(
        indexes: &[PathBuf],
        root: &Path,
        source: impl Fn(&str) -> Option<&'s str>,
    ) -> Self {
        let mut names = Self::default();
        for index in indexes {
            // Every document is read before the first one is used: a broken
            // index is not used in part.
            let read = Contents::of(index).and_then(|contents| {
                let base = contents.base(index, root, &source);
                names.own_packages.extend(contents.own_packages);
                names.add(index, &base, &source)
            });
            if let Err(error) = read {
                names
                    .report
                    .unusable
                    .push((index.clone(), error.to_string()));
            }
        }
        names.report.files = names.files.keys().cloned().collect();
        names.report.files.sort_unstable();
        names.report.changed.sort();
        names.report.changed.dedup();
        names
            .report
            .changed
            .retain(|file| !names.files.contains_key(file));
        names
    }

    /// What became of the files the indexes cover.
    pub fn report(&self) -> &ScipReport {
        &self.report
    }

    /// Whether an index explains the names in `file`.
    pub(crate) fn explains(&self, file: &str) -> bool {
        self.files.contains_key(file)
    }

    /// What the name at `at` in `file` refers to; `None` when the indexes do
    /// not say.
    pub(crate) fn meaning(&self, file: &str, at: NamePosition) -> Option<Meaning<'_>> {
        let names = self.files.get(file)?;
        let first = names.partition_point(|name| name.at < at);
        let symbols: Vec<&Symbol> = names[first..]
            .iter()
            .take_while(|name| name.at == at)
            .map(|name| &self.symbols[name.symbol])
            .collect();
        let definitions: Vec<_> = symbols.iter().flat_map(|s| &s.definitions).collect();
        if !definitions.is_empty() {
            return Some(Meaning::Defined(definitions));
        }
        // What the project should define, but the index does not cover, or in a
        // file that has changed, is not known.
        let is_known = |symbol: &&Symbol| {
            let package = symbol.package.as_ref();
            package.is_some_and(|package| !self.own_packages.contains(package))
        };
        if !symbols.iter().all(is_known) {
            return None;
        }
        symbols.first()?.package.as_deref().map(Meaning::Library)
    }

    /// Makes `packages` the project's own.
    pub(crate) fn add_own_packages(&mut self, packages: Vec<String>) {
        self.own_packages
            .extend(packages.into_iter().map(String::into_boxed_str));
    }

    /// Adds the files of `index`, whose paths start at `base`.
    fn add<'s>(
        &mut self,
        index: &Path,
        base: &str,
        source: &impl Fn(&str) -> Option<&'s str>,
    ) -> io::Result<()> {
        read_index(index, |field, document| {
            if field != DOCUMENT {
                return Ok(());
            }
            let file = format!("{base}{}", document::path(document)?);
            let Some(source) = source(&file) else {
                self.report.foreign += 1;
                return Ok(());
            };
            match document::occurrences(document, source)? {
                Some(occurrences) if !self.files.contains_key(&file) => {
                    self.add_file(file, &occurrences);
                }
                Some(_) => {}
                None => self.report.changed.push(file),
            }
            Ok(())
        })
    }

    fn add_file(&mut self, file: String, occurrences: &[Occurrence]) {
        let mut uses: FxHashMap<(&str, &str), usize> = FxHashMap::default();
        for o in occurrences {
            *uses.entry((o.symbol, o.text)).or_default() += 1;
        }
        let mut names = Vec::with_capacity(occurrences.len());
        for o in occurrences {
            // `new Session()` refers to the class, as in the call graph.
            let constructed = symbol::constructed(o.symbol);
            if constructed.is_some() && o.is_definition {
                continue;
            }
            let means = constructed.unwrap_or(o.symbol);
            let is_its_name = symbol::name(means) == Some(o.text);
            if !is_its_name && uses[&(o.symbol, o.text)] < 2 {
                continue;
            }
            let symbol = self.symbol(means, &file);
            let at = NamePosition {
                line: o.line + 1,
                column: o.start,
            };
            if o.is_definition {
                let definition = Definition {
                    file: file.clone(),
                    line: at.line,
                    name: o.text.to_string(),
                    is_local: symbol::is_local(means),
                };
                let definitions = &mut self.symbols[symbol].definitions;
                if definitions.len() < MAX_DEFINITIONS && !definitions.contains(&definition) {
                    definitions.push(definition);
                }
            }
            names.push(Name { at, symbol });
        }
        names.sort_unstable();
        names.dedup();
        self.files.insert(file, names);
    }

    /// The place of `symbol` in [`symbols`](Self::symbols), as `file` means it.
    fn symbol(&mut self, symbol: &str, file: &str) -> usize {
        let is_local = symbol::is_local(symbol);
        let key = if is_local {
            format!("{file} {symbol}").into_boxed_str()
        } else {
            symbol.into()
        };
        *self.ids.entry(key).or_insert_with(|| {
            self.symbols.push(Symbol {
                package: symbol::package(symbol)
                    .filter(|_| !is_local)
                    .map(Into::into),
                definitions: Vec::new(),
            });
            self.symbols.len() - 1
        })
    }
}

/// Fields of an index.
const METADATA: u64 = 1;
const DOCUMENT: u64 = 2;

fn read_index(index: &Path, field: impl FnMut(u64, &[u8]) -> io::Result<()>) -> io::Result<()> {
    // A pipe or a device could be read forever.
    if !index.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "it is no file"));
    }
    wire::read_fields(BufReader::new(File::open(index)?), field)
}

/// What an index covers.
struct Contents {
    /// The directory that was indexed, on the machine that did.
    root: Option<PathBuf>,
    paths: Vec<String>,
    /// The packages it has a definition of.
    own_packages: FxHashSet<Box<str>>,
}

impl Contents {
    fn of(index: &Path) -> io::Result<Self> {
        let mut contents = Self {
            root: None,
            paths: Vec::new(),
            own_packages: FxHashSet::default(),
        };
        read_index(index, |field, bytes| {
            match field {
                METADATA => {
                    for field in Fields(bytes) {
                        if let (3, value) = field? {
                            contents.root = file_uri(value.text()?);
                        }
                    }
                }
                DOCUMENT => {
                    contents.paths.push(document::path(bytes)?.to_string());
                    let packages = document::defined(bytes)?;
                    for package in packages.into_iter().filter_map(symbol::package) {
                        if !contents.own_packages.contains(package) {
                            contents.own_packages.insert(package.into());
                        }
                    }
                }
                _ => {}
            }
            Ok(())
        })?;
        if contents.paths.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "it is no SCIP index, or an empty one",
            ));
        }
        Ok(contents)
    }

    /// Where below `root` the paths of `index` start, as a prefix for them: in
    /// the directory that was indexed, when that is below `root`, at `root`
    /// itself, or where the index lies. The one under which most paths are
    /// files of the analysis.
    fn base<'s>(
        &self,
        index: &Path,
        root: &Path,
        source: impl Fn(&str) -> Option<&'s str>,
    ) -> String {
        let below_root = |dir: &Path| {
            let parts = dir.strip_prefix(root).ok()?.components();
            let parts: Option<Vec<&str>> = parts.map(|c| c.as_os_str().to_str()).collect();
            Some(parts?.iter().map(|part| format!("{part}/")).collect())
        };
        let candidates: [Option<String>; 3] = [
            self.root.as_deref().and_then(below_root),
            Some(String::new()),
            index.parent().and_then(below_root),
        ];
        let files = |base: &String| {
            let known = self
                .paths
                .iter()
                .filter(|path| source(&format!("{base}{path}")).is_some());
            known.count()
        };
        let mut best = (0, String::new());
        for base in candidates.into_iter().flatten() {
            let files = files(&base);
            if files > best.0 {
                best = (files, base);
            }
        }
        best.1
    }
}

/// The path of a `file://` URI of this machine.
fn file_uri(uri: &str) -> Option<PathBuf> {
    reqwest::Url::parse(uri).ok()?.to_file_path().ok()
}

#[cfg(test)]
mod tests {
    use super::test_index::{bytes, index, TestDocument};
    use super::*;

    const RUN: &str = "s npm app 1 src/`run.ts`/run().";
    const FETCH: &str = "s npm axios 1 lib/fetch().";

    /// The files of a project, and indexes of them in a directory.
    struct Project {
        dir: tempfile::TempDir,
        sources: Vec<(&'static str, &'static str)>,
    }

    impl Project {
        fn new(sources: &[(&'static str, &'static str)]) -> Self {
            Self {
                dir: tempfile::tempdir().unwrap(),
                sources: sources.to_vec(),
            }
        }

        fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }

        fn read(&self, indexes: &[PathBuf]) -> ScipNames {
            ScipNames::read(indexes, self.dir.path(), |path| {
                let file = self.sources.iter().find(|(name, _)| *name == path);
                file.map(|(_, source)| *source)
            })
        }

        /// The names in one index of `documents`, made in `root`.
        fn names(&self, root: &str, documents: Vec<TestDocument>) -> ScipNames {
            self.read(&[self.write("index.scip", &index(root, documents))])
        }
    }

    fn at(line: u32, column: u32) -> NamePosition {
        NamePosition { line, column }
    }

    fn definition(file: &str, line: u32, name: &str) -> Definition {
        Definition {
            file: file.into(),
            line,
            name: name.into(),
            is_local: false,
        }
    }

    fn run_ts() -> TestDocument {
        TestDocument::new("run.ts").occurrence([0, 9, 12], RUN, true)
    }

    #[test]
    fn a_name_means_the_definition_the_index_says() {
        let project = Project::new(&[
            ("run.ts", "function run() {}\n"),
            ("app.ts", "\nrun(); fetch(); go(); other();\n"),
        ]);
        let app = TestDocument::new("app.ts")
            .occurrence([1, 0, 3], RUN, false)
            .occurrence([1, 7, 12], FETCH, false)
            .occurrence([1, 16, 18], "s npm app 1 src/`go.ts`/go().", false);
        let names = project.names("file:///elsewhere", vec![app, run_ts()]);
        let run = definition("run.ts", 1, "run");
        assert_eq!(
            names.meaning("app.ts", at(2, 0)),
            Some(Meaning::Defined(vec![&run]))
        );
        assert_eq!(
            names.meaning("app.ts", at(2, 7)),
            Some(Meaning::Library("s npm axios"))
        );
        // The project's own, but in no file of the index.
        assert_eq!(names.meaning("app.ts", at(2, 16)), None);
        // Not in the index.
        assert_eq!(names.meaning("app.ts", at(2, 22)), None);
        assert_eq!(names.meaning("app.ts", at(1, 0)), None);
        assert_eq!(names.meaning("lib.ts", at(2, 0)), None);
        assert_eq!(
            names.report(),
            &ScipReport {
                files: vec!["app.ts".into(), "run.ts".into()],
                ..ScipReport::default()
            }
        );
    }

    /// A small file must not become a large index.
    #[test]
    fn what_an_index_says_again_counts_once() {
        let project = Project::new(&[("app.ts", "function run() {}\nrun();\n")]);
        let mut app = TestDocument::new("app.ts");
        for _ in 0..1_000 {
            app = app
                .occurrence([0, 9, 12], RUN, true)
                .occurrence([1, 0, 3], RUN, false);
        }
        let names = project.names("file:///repo", vec![app]);
        assert_eq!(names.files["app.ts"].len(), 2);
        assert_eq!(
            names.meaning("app.ts", at(2, 0)),
            Some(Meaning::Defined(vec![&definition("app.ts", 1, "run")]))
        );
    }

    #[test]
    fn an_index_with_a_broken_document_is_not_used_at_all() {
        let project = Project::new(&[("run.ts", "function run() {}\n")]);
        let mut broken = index("file:///repo", vec![run_ts()]);
        // An occurrence whose range has two numbers.
        let occurrence = [bytes(1, &[0, 0]), bytes(2, RUN.as_bytes())].concat();
        broken.extend(bytes(
            2,
            &[bytes(1, b"app.ts"), bytes(2, &occurrence)].concat(),
        ));
        let names = project.read(&[project.write("index.scip", &broken)]);
        assert_eq!(names.report().files, [""; 0]);
        assert_eq!(names.report().unusable.len(), 1);
        assert!(!names.explains("run.ts"));
    }

    /// `node.toString()` for a `node: string | Node`.
    #[test]
    fn a_member_of_a_union_type_is_that_of_each_type() {
        let source = "class Node { toString() {} }
node.toString(); node.length;
";
        let project = Project::new(&[("app.ts", source)]);
        let (own, of_string) = (
            "s npm app 1 Node#toString().",
            "s npm es 1 String#toString().",
        );
        let app = TestDocument::new("app.ts")
            .occurrence([0, 13, 21], own, true)
            .occurrence([1, 5, 13], of_string, false)
            .occurrence([1, 5, 13], own, false)
            .occurrence([1, 22, 28], "s npm es 1 String#length.", false)
            .occurrence([1, 22, 28], "s npm app 1 Node#length.", false);
        let names = project.names("file:///repo", vec![app]);
        let to_string = definition("app.ts", 1, "toString");
        assert_eq!(
            names.meaning("app.ts", at(2, 5)),
            Some(Meaning::Defined(vec![&to_string]))
        );
        // One of them is the project's, and not in the index.
        assert_eq!(names.meaning("app.ts", at(2, 22)), None);
    }

    #[test]
    fn a_changed_file_is_left_out_and_named() {
        let project = Project::new(&[
            ("run.ts", "\nfunction run() {}\n"), // a line more than indexed
            ("app.ts", "run()\n"),
        ]);
        let app = TestDocument::new("app.ts").occurrence([0, 0, 3], RUN, false);
        let gone = TestDocument::new("gone.ts").occurrence([0, 0, 3], RUN, false);
        let names = project.names("file:///repo", vec![run_ts(), app, gone]);
        // `run` belongs to the project, so it is not taken for a library.
        assert_eq!(names.meaning("app.ts", at(1, 0)), None);
        assert_eq!(
            names.report(),
            &ScipReport {
                files: vec!["app.ts".into()],
                changed: vec!["run.ts".into()],
                foreign: 1,
                unusable: vec![],
            }
        );
    }

    #[test]
    fn another_name_counts_when_the_file_uses_it_twice() {
        let project = Project::new(&[
            ("run.ts", "function run() {}\n"),
            ("app.ts", "import { run as go } from './run'\ngo()\n"),
            ("edited.ts", "import { run } from './run'\nfly()\n"),
        ]);
        let app = TestDocument::new("app.ts")
            .occurrence([0, 9, 12], RUN, false)
            .occurrence([0, 16, 18], RUN, false)
            .occurrence([1, 0, 2], RUN, false);
        // `run()` when it was indexed.
        let edited = TestDocument::new("edited.ts")
            .occurrence([0, 9, 12], RUN, false)
            .occurrence([1, 0, 3], RUN, false);
        let names = project.names("file:///repo", vec![run_ts(), app, edited]);
        let run = definition("run.ts", 1, "run");
        assert_eq!(
            names.meaning("app.ts", at(2, 0)),
            Some(Meaning::Defined(vec![&run]))
        );
        assert_eq!(names.meaning("edited.ts", at(2, 0)), None);
    }

    #[test]
    fn a_local_symbol_is_that_of_its_file() {
        let project = Project::new(&[("a.ts", "f; f()\n"), ("b.ts", " f; f()\n")]);
        let document = |path, column: u32| {
            TestDocument::new(path)
                .occurrence([0, column, column + 1], "local 1", true)
                .occurrence([0, column + 3, column + 4], "local 1", false)
        };
        let names = project.names(
            "file:///repo",
            vec![document("a.ts", 0), document("b.ts", 1)],
        );
        for (file, column) in [("a.ts", 3), ("b.ts", 4)] {
            let f = Definition {
                is_local: true,
                ..definition(file, 1, "f")
            };
            assert_eq!(
                names.meaning(file, at(1, column)),
                Some(Meaning::Defined(vec![&f]))
            );
        }
    }

    #[test]
    fn the_paths_of_an_index_start_where_most_are_files_of_the_project() {
        let project = Project::new(&[("web/run.ts", "function run() {}\n")]);
        let below = format!("file://{}/web", project.dir.path().display());
        let has_run = |names: ScipNames| names.files.contains_key("web/run.ts");
        // The indexed directory is below the project's.
        assert!(has_run(project.names(&below, vec![run_ts()])));
        // Made on another machine; the index lies in the indexed directory.
        let bytes = index("file:///home/ci/web", vec![run_ts()]);
        let lies_there = project.write("web/index.scip", &bytes);
        assert!(has_run(project.read(&[lies_there])));
        // Nothing says where: no file is explained.
        let names = project.read(&[project.write("index.scip", &bytes)]);
        assert_eq!((names.report().files.len(), names.report().foreign), (0, 1));
    }

    #[test]
    fn several_indexes_explain_one_project() {
        let project = Project::new(&[("run.ts", "function run() {}\n"), ("app.ts", "run()\n")]);
        let app = |symbol| TestDocument::new("app.ts").occurrence([0, 0, 3], symbol, false);
        let first = project.write("1.scip", &index("file:///repo", vec![app(RUN)]));
        let second = project.write("2.scip", &index("file:///repo", vec![run_ts(), app(FETCH)]));
        let names = project.read(&[first, second]);
        // The first that has a file explains it.
        assert_eq!(
            names.meaning("app.ts", at(1, 0)),
            Some(Meaning::Defined(vec![&definition("run.ts", 1, "run")]))
        );
    }

    #[test]
    fn an_index_that_cannot_be_read_is_named_with_the_reason() {
        let project = Project::new(&[("run.ts", "function run() {}\n")]);
        let whole = index("file:///repo", vec![run_ts()]);
        let good = project.write("good.scip", &whole);
        let bad = [
            project.write("cut.scip", &whole[..whole.len() - 4]),
            project.write("text.scip", b"no index at all"),
            project.write("empty.scip", b""),
            project.dir.path().join("missing.scip"),
            project.dir.path().to_path_buf(),
        ];
        let names = project.read(&[&bad[..], &[good]].concat());
        assert_eq!(names.report().files, ["run.ts"]);
        let unusable: Vec<_> = names.report().unusable.iter().map(|(p, _)| p).collect();
        assert_eq!(unusable, bad.iter().collect::<Vec<_>>());
    }

    #[test]
    fn a_path_that_leads_out_of_the_project_is_no_file_of_it() {
        let project = Project::new(&[("run.ts", "function run() {}\n")]);
        for path in ["../run.ts", "/run.ts", "./run.ts", ""] {
            let document = TestDocument::new(path).occurrence([0, 9, 12], RUN, true);
            let names = project.names("file:///repo", vec![document]);
            assert_eq!(names.report().files, [""; 0], "{path}");
        }
    }
}
