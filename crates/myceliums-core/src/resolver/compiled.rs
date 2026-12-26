//! What the names in the code refer to, where a SCIP index says so (#219).

use super::{CallResolution, CallResolver, DefId, Site, Targets, Unlinked, MAX_AMBIGUOUS_TARGETS};
use crate::parser::{CallForm, CallReference};
use crate::scip::{Definition, Meaning};

impl CallResolver {
    /// Finds the packages of the project that no index covers, as in a
    /// monorepo with an index of one of them: what an import finds in the
    /// project is no library's.
    pub(super) fn find_own_packages(&mut self, calls: &[CallReference]) {
        let own = calls.iter().filter_map(|call| {
            let meaning = self.scip.meaning(call.file.as_deref()?, call.name_at?)?;
            let Meaning::Library(package) = meaning else {
                return None;
            };
            let (site, _) = self.site(call)?;
            let targets = self.targets(&site, call).ok()?;
            let is_import = |&(_, how): &(DefId, CallResolution)| how == CallResolution::Import;
            targets.iter().all(is_import).then(|| package.to_string())
        });
        let own = own.collect();
        self.scip.add_own_packages(own);
    }

    /// The targets of `call` as a compiler has resolved it. `None` when no
    /// index says, or names something that is no symbol of ours: then the
    /// scopes decide.
    pub(super) fn compiled_targets(&self, site: &Site, call: &CallReference) -> Option<Targets> {
        // `super(…)` names no constructor.
        if call.form == CallForm::SuperConstructor {
            return None;
        }
        let definitions = match self.scip.meaning(site.file, call.name_at?)? {
            Meaning::Library(_) => return Some(Err(Unlinked::Library)),
            Meaning::Defined(definitions) => definitions,
        };
        let targets = self.compiled(&definitions, site, call)?;
        // `digest = sha256; digest()`: the compiler stops at the variable.
        let name = call.callee_name.as_str();
        let is_alias = self.unalias(site, name) != name;
        (!is_alias || targets != Err(Unlinked::ThroughVariable)).then_some(targets)
    }

    fn compiled(
        &self,
        definitions: &[&Definition],
        site: &Site,
        call: &CallReference,
    ) -> Option<Targets> {
        let mut symbols: Vec<DefId> = definitions
            .iter()
            .filter_map(|definition| self.defined_by(definition))
            .collect();
        symbols.sort_unstable();
        symbols.dedup();
        if symbols.is_empty() {
            let is_variable = definitions.iter().all(|d| d.is_local);
            return is_variable.then_some(Err(Unlinked::ThroughVariable));
        }
        let is_type = symbols.iter().any(|&id| self.defs[id].is_class_like());
        symbols.retain(|&id| self.defs[id].is_callable());
        if symbols.len() > 1 {
            // scip-python has one symbol for the functions of a name in two
            // functions: the one in scope.
            let in_scope = self.targets(site, call).unwrap_or_default();
            if in_scope.iter().any(|(id, _)| symbols.contains(id)) {
                symbols.retain(|id| in_scope.iter().any(|(target, _)| target == id));
            }
        }
        match symbols.len() {
            // Go's `Writer(file)` converts to an interface.
            0 if is_type => Some(Err(Unlinked::Unresolved)),
            0 => Some(Err(Unlinked::ThroughVariable)),
            1 => Some(Ok(vec![(symbols[0], CallResolution::Exact)])),
            2..=MAX_AMBIGUOUS_TARGETS => Some(Ok(symbols
                .into_iter()
                .map(|id| (id, CallResolution::Ambiguous))
                .collect())),
            _ => Some(Err(Unlinked::TooManyCandidates)),
        }
    }

    /// The symbol whose name stands where `definition` is.
    fn defined_by(&self, definition: &Definition) -> Option<DefId> {
        let ids = self.by_file.get(&definition.file)?;
        let defined = ids
            .iter()
            .copied()
            .filter(|&id| {
                let def = &self.defs[id];
                def.name_line == Some(definition.line) && def.name == definition.name
            })
            .min_by_key(|&id| self.defs[id].end - self.defs[id].start)?;
        let signature = &self.defs[defined];
        if !signature.is_signature {
            return Some(defined);
        }
        self.named(&signature.name).find(|&id| {
            let def = &self.defs[id];
            def.file == signature.file && def.qualified == signature.qualified
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::{to_code_symbols, SourceLanguage, SourceParser};
    use crate::scip::test_index::{index, TestDocument};
    use crate::scip::ScipNames;
    use std::path::Path;

    /// The calls between functions of a project, as `caller -> callee label`.
    struct Project(&'static [(&'static str, &'static str)]);

    /// Which symbol the `nth` (from 0) `word` of a file is, and whether it is
    /// defined there.
    type Name = (&'static str, usize, &'static str, bool);

    impl Project {
        fn calls(&self, documents: &[(&'static str, &[Name])]) -> Vec<String> {
            let documents = documents.iter().map(|(file, names)| {
                names
                    .iter()
                    .fold(TestDocument::new(file), |doc, &(word, nth, id, defined)| {
                        doc.occurrence(self.range(file, word, nth), id, defined)
                    })
            });
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("index.scip");
            std::fs::write(&path, index("file:///repo", documents.collect())).unwrap();
            let names = ScipNames::read(&[path], dir.path(), |file| {
                self.0.iter().find(|(f, _)| *f == file).map(|(_, s)| *s)
            });
            assert_eq!(names.report().changed, [""; 0]);

            let mut resolver = CallResolver::new();
            resolver.set_scip(names);
            let mut calls = Vec::new();
            let mut symbols = Vec::new();
            for (file, source) in self.0 {
                let extension = Path::new(file).extension().unwrap().to_str().unwrap();
                let language = SourceLanguage::from_extension(extension).unwrap();
                let parsed = SourceParser::new(language).unwrap().parse(source).unwrap();
                for symbol in to_code_symbols(&parsed.symbols, file, "repo") {
                    resolver.register_symbol(&symbol);
                    symbols.push(symbol);
                }
                let (imports, bindings) = (&parsed.imports, &parsed.bindings);
                resolver.register_file(file, imports, &parsed.aliases, bindings, &parsed.declared);
                calls.extend(parsed.calls.into_iter().map(|call| CallReference {
                    file: Some(file.to_string()),
                    ..call
                }));
            }
            let name = |uid: &str| {
                let symbol = symbols.iter().find(|s| s.uid == uid).unwrap();
                format!("{}:{}", symbol.qualified_name, symbol.start_line)
            };
            let edges = resolver.resolve_calls(&calls, "repo");
            let mut edges: Vec<String> = edges
                .iter()
                .map(|edge| {
                    let label = CallResolution::from_metadata(&edge.metadata).unwrap();
                    let (from, to) = (name(&edge.source_uid), name(&edge.target_uid));
                    format!("{from} -> {to} {}", label.label())
                })
                .collect();
            edges.sort();
            edges
        }

        /// Line and columns of the `nth` `word` in `file`.
        fn range(&self, file: &str, word: &str, nth: usize) -> [u32; 3] {
            let (_, source) = self.0.iter().find(|(f, _)| *f == file).unwrap();
            let (at, _) = source.match_indices(word).nth(nth).unwrap();
            let line = source[..at].matches('\n').count();
            let start = at - source[..at].rfind('\n').map_or(0, |newline| newline + 1);
            [line, start, start + word.len()].map(|n| n as u32)
        }
    }

    const SAVE: &str = "s npm app 1 src/`store.ts`/save().";

    #[test]
    fn an_alias_and_a_library_method_are_what_the_compiler_says() {
        let project = Project(&[
            (
                "store.ts",
                "export function save() {}\nclass Store {\n  load() {}\n}\n",
            ),
            (
                "app.ts",
                "function run(disk) {\n  const persist = pick(save);\n  persist();\n  \
                 disk.load();\n}\n",
            ),
        ]);
        // Without an index, only one method has that name.
        assert_eq!(project.calls(&[]), ["run:1 -> Store.load:3 name-match"]);
        let store: &[Name] = &[("save", 0, SAVE, true)];
        let app: &[Name] = &[
            ("save", 0, SAVE, false),
            ("persist", 0, SAVE, false),
            ("persist", 1, SAVE, false),
            ("load", 0, "s npm level 8 Level#load().", false),
        ];
        assert_eq!(
            project.calls(&[("store.ts", store), ("app.ts", app)]),
            ["run:1 -> save:1 exact"]
        );
    }

    #[test]
    fn an_overload_is_the_one_the_compiler_picked() {
        let project = Project(&[(
            "Repo.java",
            "class Repo {\n  void find(int id) {}\n  void find(String name) {}\n  \
             void run(Object key) {\n    find(key);\n  }\n}\n",
        )]);
        let names: &[Name] = &[
            ("find", 0, "s maven app 1 Repo#find().", true),
            ("find", 1, "s maven app 1 Repo#find(+1).", true),
            ("find", 2, "s maven app 1 Repo#find(+1).", false),
        ];
        assert_eq!(
            project.calls(&[("Repo.java", names)]),
            ["Repo.run:4 -> Repo.find:3 exact"]
        );
    }

    #[test]
    fn a_function_with_overload_signatures_is_the_one_that_follows_them() {
        let project = Project(&[(
            "pick.py",
            "@overload\ndef pick(key: str) -> str: ...\n@overload\ndef pick(key: int) -> int: ...\n\
             def pick(key):\n    return key\n\ndef load():\n    pick(1)\n\n\
             def run(chosen):\n    chosen(1)\n",
        )]);
        assert_eq!(project.calls(&[]), ["load:8 -> pick:5 name-match"]);
        // The compiler names the first signature.
        const PICK: &str = "s python app 1 pick/pick().";
        let names: &[Name] = &[
            ("pick", 0, PICK, true),
            ("pick", 3, PICK, false),
            ("chosen", 0, PICK, false),
            ("chosen", 1, PICK, false),
        ];
        assert_eq!(
            project.calls(&[("pick.py", names)]),
            ["load:8 -> pick:5 exact", "run:11 -> pick:5 exact"]
        );
    }

    #[test]
    fn of_functions_that_share_a_symbol_the_one_in_scope_is_called() {
        let project = Project(&[(
            "test_app.py",
            "class TestStream:\n    def test_sync(self):\n        def gen():\n            pass\n        \
             gen()\n\n    def test_async(self):\n        def gen():\n            pass\n        gen()\n",
        )]);
        const GEN: &str = "s python app 1 test_app/TestStream#gen().";
        let names: &[Name] = &[
            ("gen", 0, GEN, true),
            ("gen", 1, GEN, false),
            ("gen", 2, GEN, true),
            ("gen", 3, GEN, false),
        ];
        assert_eq!(
            project.calls(&[("test_app.py", names)]),
            [
                "TestStream.test_async:7 -> TestStream.gen:8 exact",
                "TestStream.test_sync:2 -> TestStream.gen:3 exact"
            ]
        );
    }

    #[test]
    fn a_constructor_call_reaches_the_class() {
        let project = Project(&[(
            "app.ts",
            "class Session {\n  constructor() {}\n}\nfunction open() {\n  const Kind = Session;\n  \
             return new Kind();\n}\n",
        )]);
        let names: &[Name] = &[
            ("Session", 0, "s npm app 1 `app.ts`/Session#", true),
            (
                "constructor",
                0,
                "s npm app 1 `app.ts`/Session#`<constructor>`().",
                true,
            ),
            (
                "Kind",
                0,
                "s npm app 1 `app.ts`/Session#`<constructor>`().",
                false,
            ),
            (
                "Kind",
                1,
                "s npm app 1 `app.ts`/Session#`<constructor>`().",
                false,
            ),
        ];
        assert_eq!(
            project.calls(&[("app.ts", names)]),
            ["open:4 -> Session:1 exact"]
        );
    }

    #[test]
    fn a_variable_is_no_function_of_the_same_name() {
        let project = Project(&[
            ("store.py", "def save():\n    pass\n"),
            ("app.py", "from store import save\n\ndef run(items):\n    for save in items:\n        save()\n"),
        ]);
        let app: &[Name] = &[("save", 1, "local 1", true), ("save", 2, "local 1", false)];
        assert_eq!(project.calls(&[("app.py", app)]), [""; 0]);
    }

    #[test]
    fn a_variable_set_to_a_function_is_that_function() {
        let project = Project(&[(
            "auth.py",
            "def sha256(text):\n    pass\n\ndef check(text):\n    digest = sha256\n    digest(text)\n",
        )]);
        let names: &[Name] = &[
            ("sha256", 0, "s python app 1 auth/sha256().", true),
            ("digest", 0, "local 1", true),
            ("sha256", 1, "s python app 1 auth/sha256().", false),
            ("digest", 1, "local 1", false),
        ];
        assert_eq!(
            project.calls(&[("auth.py", names)]),
            ["check:4 -> sha256:1 name-match"]
        );
    }

    #[test]
    fn a_type_conversion_is_no_call() {
        let project = Project(&[(
            "io.go",
            "package io\n\ntype Writer interface {\n\tWrite()\n}\n\n\
             func Open(file File) Writer {\n\treturn Writer(file)\n}\n",
        )]);
        const WRITER: &str = "s gomod io 1 `io`/Writer#";
        let names: &[Name] = &[("Writer", 0, WRITER, true), ("Writer", 2, WRITER, false)];
        assert_eq!(project.calls(&[("io.go", names)]), [""; 0]);
    }

    #[test]
    fn a_package_no_index_covers_is_the_projects_when_an_import_reaches_it() {
        let project = Project(&[
            (
                "store.ts",
                "export function save() {}\nexport class Disk {\n  load() {}\n}\n",
            ),
            (
                "app.ts",
                "import { save } from './store'\nfunction run(disk) {\n  save();\n  \
                 disk.load();\n}\nfunction open(level) {\n  level.load();\n}\n",
            ),
        ]);
        let save = ("save", 1, "s npm store 1 `store.ts`/save().", false);
        let of_disk = ("load", 0, "s npm store 1 `store.ts`/Disk#load().", false);
        let of_level = ("load", 1, "s npm level 8 Level#load().", false);
        assert_eq!(
            project.calls(&[("app.ts", &[save, of_disk, of_level])]),
            ["run:2 -> Disk.load:3 name-match", "run:2 -> save:1 import"]
        );
        // Without the import, `store` is a package like `level`.
        assert_eq!(
            project.calls(&[("app.ts", &[of_disk, of_level])]),
            ["run:2 -> save:1 import"]
        );
    }

    #[test]
    fn the_scopes_decide_what_the_index_leaves_open() {
        let project = Project(&[
            ("store.ts", "export function save() {}\n"),
            (
                "app.ts",
                "import { save } from './store'\nfunction run() {\n  save();\n}\n",
            ),
        ]);
        let by_import = ["run:2 -> save:1 import"];
        // The index has the file, but not this name.
        assert_eq!(project.calls(&[("app.ts", &[])]), by_import);
        // It means something that is no symbol of the graph.
        let store: &[Name] = &[("export", 0, "s npm app 1 `store.ts`/other.", true)];
        let app: &[Name] = &[("save", 1, "s npm app 1 `store.ts`/other.", false)];
        assert_eq!(
            project.calls(&[("store.ts", store), ("app.ts", app)]),
            by_import
        );
    }
}
