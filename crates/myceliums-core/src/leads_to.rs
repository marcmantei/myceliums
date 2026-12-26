//! What control reaches without a call in the code (#220): `LEADS_TO` edges.
//!
//! `list.map(parse)` runs `parse`, a framework runs the component of
//! `<UserCard />`, and the test runner runs the calls of a test block. No
//! function of the project calls them, so the call graph ends there. A
//! `LEADS_TO` edge goes on: from the function or class that uses a
//! definition to that definition, or from the file when the use is in no
//! definition at all.
//!
//! Such an edge is no call and never stands in for one: `CALLS` edges are
//! what they would be without it, and a pair of definitions with a `CALLS`
//! edge gets no `LEADS_TO` edge. Its metadata ([`Lead`]) says how the source
//! uses the target ([`How`]) and in which line.
//!
//! **Precision first.** The name must lead to exactly one definition by the
//! scopes of the language or by a SCIP index. A parameter or variable of that
//! name, a receiver of unknown type, or several candidates give no edge.
//!
//! The parsers find the uses ([`crate::parser::NameUse`]), the call resolver
//! finds the definitions, and the graph walks ([`crate::navigation`]) follow
//! the edges like calls.

use serde::{Deserialize, Serialize};

/// How one definition leads to another that it does not call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum How {
    /// Uses it as a value: `list.map(parse)`, `on("x", handler)`,
    /// `this::save`.
    Value,
    /// Renders it: `<UserCard />`.
    Component,
    /// Is decorated with it: `@cached`.
    Decorator,
    /// Calls it, but outside every function: in a script, a test block, the
    /// initializer of a field.
    TopLevel,
}

impl How {
    /// The word for it in the edge metadata and in answers.
    pub fn label(self) -> &'static str {
        match self {
            How::Value => "value",
            How::Component => "component",
            How::Decorator => "decorator",
            How::TopLevel => "top-level",
        }
    }
}

/// The metadata of a `LEADS_TO` edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lead {
    /// How the source uses the target.
    pub how: How,
    /// The line of the first such use, from 1.
    pub line: u32,
    /// The file, when the edge starts there and not at a symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

impl Lead {
    /// The metadata as stored.
    pub fn to_metadata(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Reads [`to_metadata`](Self::to_metadata) back; `None` for the metadata
    /// of another edge kind.
    pub fn from_metadata(metadata: &str) -> Option<Self> {
        serde_json::from_str(metadata).ok()
    }

    /// `value, line 12`: how an answer tells the edge from a call.
    pub fn describe(&self) -> String {
        format!("{}, line {}", self.how.label(), self.line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_metadata_reads_back() {
        let lead = Lead {
            how: How::TopLevel,
            line: 12,
            file: Some("src/a.test.ts".to_string()),
        };
        let metadata = lead.to_metadata();
        assert_eq!(
            metadata,
            r#"{"how":"top-level","line":12,"file":"src/a.test.ts"}"#
        );
        assert_eq!(Lead::from_metadata(&metadata), Some(lead.clone()));
        assert_eq!(lead.describe(), "top-level, line 12");
        assert_eq!(Lead::from_metadata("line:3;resolved:exact"), None);
    }
}

/// Whole projects: which uses become an edge, and which do not.
#[cfg(test)]
mod project_tests {
    use super::*;
    use crate::Analyzer;
    use myceliums_storage::{RelationshipKind, Store};
    use std::path::Path;

    /// Every LEADS_TO edge of a project as `source -> target (how, line)`,
    /// sorted; a file is its path, a definition its qualified name.
    async fn leads(files: &[(&str, &str)]) -> Vec<String> {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("project");
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let store = Store::open(&dir.path().join("db"), "leads").await.unwrap();
        let analyzer = Analyzer::new(store, root).set_skip_embeddings(true);
        analyzer.analyze().await.unwrap();
        let symbols = analyzer.store().get_symbols().await.unwrap();
        let name = |uid: &str| {
            let symbol = symbols.iter().find(|s| s.uid == uid)?;
            Some(format!("{}:{}", symbol.file_path, symbol.qualified_name))
        };
        let edges = analyzer
            .store()
            .get_relationships_of_kind(&RelationshipKind::LeadsTo)
            .await
            .unwrap();
        let mut leads: Vec<String> = edges
            .iter()
            .map(|edge| {
                let lead = Lead::from_metadata(&edge.metadata).unwrap();
                let source = name(&edge.source_uid).or_else(|| lead.file.clone());
                let target = name(&edge.target_uid).expect("the target is a definition");
                format!("{} -> {target} ({})", source.unwrap(), lead.describe())
            })
            .collect();
        leads.sort();
        leads
    }

    #[tokio::test]
    async fn typescript_leads_follow_the_scopes() {
        let parse = "export function parse(line: string) { return line; }\n\
                     export function format(line: string) { return line; }\n";
        let app = r#"import { parse } from "./parse";
import * as all from "./parse";
function cached(target: any) { return target; }
class Store {
  load(lines: string[]) { return lines.map(this.clean); }
  clean(line: string) { return line; }
  @cached
  save() { return 1; }
}
export function UserCard(props: any) { return null; }
export function UserList(users: any[]) {
  return <ul>{users.map((user) => <UserCard user={user} />)}</ul>;
}
export function twice(lines: string[]) {
  lines.map(parse);
  return lines.map(parse);
}
export function ofModule(lines: string[]) { return lines.map(all.format); }
export function ofParameter(parse: any, lines: string[]) { return lines.map(parse); }
export function alsoCalled(lines: string[]) { parse("x"); return lines.map(parse); }
export function notInScope(lines: string[]) { return lines.map(format); }
export function ofUnknown(other: any, lines: string[]) { return lines.map(other.clean); }
"#;
        let test = "import { twice } from \"./app\";\n\
                    test(\"twice\", () => {\n  expect(twice([])).toEqual([]);\n});\n";
        let files = [
            ("src/parse.ts", parse),
            ("src/app.tsx", app),
            ("src/app.test.ts", test),
        ];
        assert_eq!(
            leads(&files).await,
            [
                "src/app.test.ts -> src/app.tsx:twice (top-level, line 3)",
                "src/app.tsx:Store.load -> src/app.tsx:Store.clean (value, line 5)",
                "src/app.tsx:Store.save -> src/app.tsx:cached (decorator, line 7)",
                "src/app.tsx:UserList -> src/app.tsx:UserCard (component, line 12)",
                "src/app.tsx:ofModule -> src/parse.ts:format (value, line 18)",
                "src/app.tsx:twice -> src/parse.ts:parse (value, line 15)",
            ]
        );
    }

    #[tokio::test]
    async fn python_leads_start_at_functions_classes_and_files() {
        let app = r#"import handlers
from handlers import on_save

def cached(function): return function
def check(value): return value

class Page:
    validators = [check]
    def render(self): return self.run(self.clean)
    @cached
    def clean(self): return 1

def main():
    register("save", on_save)
    register("load", handlers.on_load)

if __name__ == "__main__":
    main()
"#;
        let handlers = "def on_save(): pass\n\ndef on_load(): pass\n";
        assert_eq!(
            leads(&[("app.py", app), ("handlers.py", handlers)]).await,
            [
                "app.py -> app.py:main (top-level, line 18)",
                "app.py:Page -> app.py:check (value, line 8)",
                "app.py:Page.clean -> app.py:cached (decorator, line 10)",
                "app.py:Page.render -> app.py:Page.clean (value, line 9)",
                "app.py:main -> handlers.py:on_load (value, line 15)",
                "app.py:main -> handlers.py:on_save (value, line 14)",
            ]
        );
    }

    #[tokio::test]
    async fn c_leads_know_file_local_functions_and_prototypes() {
        let files = [
            ("hash.h", "int hash(const char *s);\n"),
            (
                "hash.c",
                "#include \"hash.h\"\n\
                 int hash(const char *s) { return s[0]; }\n\
                 static int compare(int a) { return a; }\n\
                 void sort(int *v) { qsort(v, 3, 4, compare); }\n",
            ),
            ("other.c", "static int compare(int a) { return -a; }\n"),
            (
                "main.c",
                "#include \"hash.h\"\n\
                 void setup(struct table *t) { t->run = hash; }\n\
                 void unknown(void) { start(compare); }\n\
                 static int count;\n\
                 void variable(void) { report(count); }\n",
            ),
            // No header of main.c declares it.
            ("count.c", "int count(void) { return 1; }\n"),
        ];
        assert_eq!(
            leads(&files).await,
            [
                "hash.c:sort -> hash.c:compare (value, line 4)",
                "main.c:setup -> hash.c:hash (value, line 2)",
            ]
        );
    }

    #[tokio::test]
    async fn a_name_with_several_definitions_leads_nowhere() {
        let java = "class Jobs {\n\
                    \x20 void all(java.util.List<String> names) {\n\
                    \x20   names.forEach(this::run);\n\
                    \x20   names.forEach(Mailer::send);\n\
                    \x20 }\n\
                    \x20 void run(String name) {}\n\
                    \x20 void add(java.util.List<String> names) { names.forEach(this::add); }\n\
                    \x20 void add(String name) {}\n\
                    \x20 void either(java.util.List<String> names) { names.forEach(this::add); }\n}\n";
        let mailer = "class Mailer { static void send(String name) {} }\n";
        assert_eq!(
            leads(&[
                ("a/Jobs.java", java),
                ("b/Mailer.java", mailer),
                ("c/Mailer.java", mailer),
            ])
            .await,
            [
                "a/Jobs.java:Jobs.add -> a/Jobs.java:Jobs.add (value, line 7)",
                "a/Jobs.java:Jobs.all -> a/Jobs.java:Jobs.run (value, line 3)",
            ]
        );
        // The name of a class is not a use of its constructor.
        let csharp = "class Log {\n  public Log() {}\n\
                      \x20 string Name() { return nameof(Log); }\n\
                      \x20 void Wire(Bus bus) { bus.Closed += OnClosed; }\n\
                      \x20 void OnClosed() {}\n}\n";
        assert_eq!(
            leads(&[("Log.cs", csharp)]).await,
            ["Log.cs:Log.Wire -> Log.cs:Log.OnClosed (value, line 4)"]
        );
    }
}
