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
    /// Runs it for a request: from the route `GET /users/:id` to its handler,
    /// and to what a handler written in place calls.
    Route,
    /// Sends the event it listens to: `emit("user.created")`.
    Event,
}

impl How {
    /// The word for it in the edge metadata and in answers.
    pub fn label(self) -> &'static str {
        match self {
            How::Value => "value",
            How::Component => "component",
            How::Decorator => "decorator",
            How::TopLevel => "top-level",
            How::Route => "route",
            How::Event => "event",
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

    /// What stands outside every function of a test file is test code, and may
    /// use what the file defines (#274).
    #[tokio::test]
    async fn test_blocks_use_the_helpers_of_their_file() {
        let board = "function makeBoard(size: number) { return size; }\n\
                     it(\"has fields\", () => {\n  makeBoard(3);\n});\n";
        let cases = "import pytest\n\n\
                     def make_cases(): return [1]\n\
                     def make_names(): return ['a']\n\n\
                     NAMES = make_names()\n\n\
                     @pytest.mark.parametrize('x', make_cases())\n\
                     def test_case(x): assert x\n";
        let user = "def make_user(name)\n  name\nend\n\n\
                    RSpec.describe 'User' do\n  it 'has a name' do\n    make_user('Ada')\n  end\nend\n";
        let files = [
            ("src/board.test.ts", board),
            ("tests/test_cases.py", cases),
            ("spec/user_spec.rb", user),
        ];
        assert_eq!(
            leads(&files).await,
            [
                "spec/user_spec.rb -> spec/user_spec.rb:make_user (top-level, line 7)",
                "src/board.test.ts -> src/board.test.ts:makeBoard (top-level, line 3)",
                "tests/test_cases.py -> tests/test_cases.py:make_cases (top-level, line 8)",
                "tests/test_cases.py -> tests/test_cases.py:make_names (top-level, line 6)",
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

    #[tokio::test]
    async fn a_route_leads_to_its_handler() {
        let users = "export function showUser(req: any, res: any) { res.json(findUser()); }\n\
                     export function findUser() { return 1; }\n\
                     export function requireLogin(req: any, res: any, next: any) { next(); }\n";
        let routes = r#"import { Router } from "express";
import { showUser, findUser, requireLogin } from "./users";
const router = Router();
router.get("/users/:id", requireLogin, showUser);
router.delete("/users/:id", (req, res) => {
  findUser();
});
export function register(app: any) {
  app.post("/users", showUser);
}
"#;
        let test = "import { showUser } from \"./users\";\napp.get(\"/try\", showUser);\n";
        let files = [
            ("src/users.ts", users),
            ("src/routes.ts", routes),
            ("src/users.test.ts", test),
        ];
        assert_eq!(
            leads(&files).await,
            [
                "src/routes.ts:DELETE /users/:id -> src/users.ts:findUser (route, line 6)",
                "src/routes.ts:GET /users/:id -> src/users.ts:requireLogin (route, line 4)",
                "src/routes.ts:GET /users/:id -> src/users.ts:showUser (route, line 4)",
                "src/routes.ts:POST /users -> src/users.ts:showUser (route, line 9)",
                "src/routes.ts:register -> src/users.ts:showUser (value, line 9)",
                "src/users.test.ts -> src/users.ts:showUser (value, line 2)",
            ]
        );
    }

    #[tokio::test]
    async fn a_route_leads_to_the_methods_of_a_class() {
        let views = "class ArticleView(View):\n    def get(self, request):\n        return 1\n\n\
                     \x20   def post(self, request):\n        return 2\n\n\
                     \x20   def clean(self):\n        return 3\n\n\n\
                     class Tags(ListView):\n    model = 1\n";
        let urls = "from django.urls import path\nfrom .views import ArticleView, Tags\n\n\
                    urlpatterns = [\n    path(\"articles/\", ArticleView.as_view()),\n\
                    \x20   path(\"tags/\", Tags.as_view()),\n]\n";
        let routes = "Rails.application.routes.draw do\n\
                      \x20 resources :articles, only: [:index, :show]\n\
                      \x20 get \"/tags\" => \"admin/app_api/tags#index\"\nend\n";
        let tags = "module Admin\n  module AppApi\n    class TagsController\n\
                    \x20     def index\n        1\n      end\n    end\n  end\nend\n";
        let controller = "class ArticlesController\n  def index\n    1\n  end\n\n  def helper\n    2\n  end\nend\n";
        let files = [
            ("blog/__init__.py", ""),
            ("blog/views.py", views),
            ("blog/urls.py", urls),
            ("config/routes.rb", routes),
            ("app/controllers/articles_controller.rb", controller),
            ("app/controllers/admin/app_api/tags_controller.rb", tags),
        ];
        let is_route = |lead: &String| lead.contains("(route");
        let found: Vec<String> = leads(&files).await.into_iter().filter(is_route).collect();
        assert_eq!(
            found,
            [
                "blog/urls.py:ANY /articles/ -> blog/views.py:ArticleView.get (route, line 5)",
                "blog/urls.py:ANY /articles/ -> blog/views.py:ArticleView.post (route, line 5)",
                "blog/urls.py:ANY /tags/ -> blog/views.py:Tags (route, line 6)",
                "config/routes.rb:GET /articles -> \
                 app/controllers/articles_controller.rb:ArticlesController.index (route, line 2)",
                "config/routes.rb:GET /tags -> \
                 app/controllers/admin/app_api/tags_controller.rb:TagsController.index \
                 (route, line 3)",
            ]
        );
    }

    #[tokio::test]
    async fn an_event_leads_to_its_listeners() {
        let users = r#"import { bus } from "./bus";
export function createUser(user: any) {
  bus.emit("user.created", user);
  bus.emit("change", user);
}
"#;
        let mails = r#"import { bus } from "./bus";
function sendWelcome(user: any) {}
function redraw() {}
function count() {}
bus.on("user.created", sendWelcome);
bus.on("change", redraw);
bus.on("user.created", () => { count(); });
"#;
        let test = "function spy() {}\nbus.on(\"user.created\", spy);\n";
        let files = [
            ("src/bus.ts", "export const bus = new EventEmitter();\n"),
            ("src/users.ts", users),
            ("src/mails.ts", mails),
            ("src/users.test.ts", test),
        ];
        let is_event = |lead: &String| lead.contains("(event");
        let found: Vec<String> = leads(&files).await.into_iter().filter(is_event).collect();
        assert_eq!(
            found,
            [
                "src/users.ts:createUser -> src/mails.ts:count (event, line 3)",
                "src/users.ts:createUser -> src/mails.ts:sendWelcome (event, line 3)",
            ]
        );
    }

    /// Nobody here sends the event, but the framework calls its listener.
    #[tokio::test]
    async fn a_file_leads_to_its_annotated_listeners() {
        let listener = "import { OnEvent } from \"@nestjs/event-emitter\";\n\
                        export class Mails {\n\
                        \x20 @OnEvent(\"order.paid\")\n\
                        \x20 receipt(order: any) {}\n}\n";
        assert_eq!(
            leads(&[("src/mails.ts", listener)]).await,
            ["src/mails.ts -> src/mails.ts:Mails.receipt (event, line 3)"]
        );
    }

    #[tokio::test]
    async fn a_rust_path_leads_through_the_modules() {
        let routes = "use crate::app;\nuse actix_web::web::get;\n\
                      pub fn api(cfg: &mut ServiceConfig) {\n\
                      \x20   cfg.route(\"/tags\", get().to(app::tags::controllers::listing));\n}\n";
        let files = [
            ("src/main.rs", "mod app;\nmod routes;\nfn main() {}\n"),
            ("src/app/mod.rs", "pub mod tags;\n"),
            ("src/app/tags/mod.rs", "pub mod controllers;\n"),
            (
                "src/app/tags/controllers.rs",
                "pub fn listing() -> u8 { 1 }\n",
            ),
            (
                "src/other/tags/controllers.rs",
                "pub fn listing() -> u8 { 2 }\n",
            ),
            ("src/routes.rs", routes),
        ];
        assert_eq!(
            leads(&files).await,
            [
                "src/routes.rs:GET /tags -> src/app/tags/controllers.rs:listing (route, line 4)",
                "src/routes.rs:api -> src/app/tags/controllers.rs:listing (value, line 4)",
            ]
        );
    }
}
