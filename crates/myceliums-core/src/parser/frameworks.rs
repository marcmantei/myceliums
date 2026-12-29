//! What the code registers with a framework (#220): the routes of a server
//! and the listeners of events.
//!
//! A framework runs code that no function of the project calls: the handler
//! of `GET /users/:id`, the listener of `user.created`. The source says so in
//! a call, `router.get("/users/:id", show)` ([`routes`], [`events`]), in an
//! annotation, `@GetMapping("/users/{id}")` ([`annotations`]), or by the
//! place of a file ([`file_routes`]).
//!
//! A route becomes a symbol of the kind `Route`, named as the source writes
//! it. What runs for a route or an event are [`NameUse`]s whose `caller_name`
//! is the route or the event.

mod annotations;
mod events;
mod file_routes;
mod routes;

use routes::servers_of;

pub use file_routes::with_routes_of;

use super::name_uses::has_no_receiver;
use super::{
    CallForm, CallReference, ImportInfo, NamePosition, NameUse, ParsedSymbol, SourceLanguage,
    SourceParser, TypeBinding,
};
use crate::leads_to::How;
use myceliums_storage::SymbolKind;
use std::cell::LazyCell;
use std::collections::HashSet;
use tree_sitter::Node;

/// Something that a framework runs code for.
struct Registered {
    /// The route or the event, as the source writes it.
    name: String,
    /// [`How::Route`] or [`How::Event`].
    how: How,
    /// The lines that register it.
    lines: (u32, u32),
    handlers: Vec<Handler>,
}

/// What runs for it.
enum Handler {
    /// What the code between these places names, and what it calls there in
    /// a function written in place.
    Within(NamePosition, NamePosition),
    /// The definition of this name that starts in this line.
    Defined(String, u32),
    /// A name put together from a string: Rails' `articles#index`.
    Named(CallReference),
}

/// What is known about the file besides its tree.
struct FileFacts<'a> {
    /// The variables that a server or its router is made for.
    servers: HashSet<&'a str>,
    imports: &'a [ImportInfo],
}

/// What the code of a file names, by the place of the name. A file can have
/// thousands of registrations, so none of them goes through all of it.
struct Named<'a> {
    uses: Vec<(NamePosition, &'a CallReference)>,
    calls: Vec<(NamePosition, &'a CallReference)>,
    /// The first and last lines of the functions, by the first.
    functions: Vec<(u32, u32)>,
}

impl<'a> Named<'a> {
    fn new(uses: &'a [NameUse], calls: &'a [CallReference], symbols: &[ParsedSymbol]) -> Self {
        let placed = |name: &'a CallReference| Some((name.name_at?, name));
        let is_named = |used: &&NameUse| !matches!(used.how, How::Route | How::Event);
        let is_function = |symbol: &&ParsedSymbol| {
            matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method)
        };
        let uses = uses.iter().filter(is_named).map(|used| &used.name);
        let functions = symbols.iter().filter(is_function);
        let mut named = Self {
            uses: uses.filter_map(placed).collect(),
            calls: calls.iter().filter_map(placed).collect(),
            functions: functions.map(|f| (f.start_line, f.end_line)).collect(),
        };
        named.uses.sort_by_key(|(at, _)| *at);
        named.calls.sort_by_key(|(at, _)| *at);
        named.functions.sort_unstable();
        named
    }

    /// The names of `list` between two places.
    fn between<'n>(
        list: &'n [(NamePosition, &'a CallReference)],
        from: NamePosition,
        to: NamePosition,
    ) -> &'n [(NamePosition, &'a CallReference)] {
        let first = list.partition_point(|(at, _)| *at < from);
        let end = list.partition_point(|(at, _)| *at < to);
        &list[first..end.max(first)]
    }

    /// The calls between two places that no named function there makes.
    fn calls_between(
        &self,
        from: NamePosition,
        to: NamePosition,
    ) -> impl Iterator<Item = &'a CallReference> + '_ {
        let first = self
            .functions
            .partition_point(|(start, _)| *start < from.line);
        let mut functions = self.functions[first..].iter().peekable();
        let mut inside_until = 0;
        let calls = Self::between(&self.calls, from, to).iter();
        calls.filter_map(move |(_, call)| {
            while let Some((_, end)) = functions.next_if(|(start, _)| *start <= call.line) {
                if *end <= to.line {
                    inside_until = inside_until.max(*end);
                }
            }
            (inside_until < call.line).then_some(*call)
        })
    }
}

/// A call, as the frameworks read it: `router.get("/users", show)`.
struct Call<'t> {
    /// `router`
    receiver: Option<Node<'t>>,
    /// `get`
    word: &'t str,
    /// The arguments, a block or lambda behind them included.
    args: Vec<Node<'t>>,
}

impl SourceParser {
    /// Adds the routes of a file to its `symbols`, and what runs for them and
    /// for its events to its `uses`.
    pub(super) fn extract_registrations(
        &self,
        root: Node,
        source: &[u8],
        (bindings, imports, calls): (&[TypeBinding], &[ImportInfo], &[CallReference]),
        symbols: &mut Vec<ParsedSymbol>,
        uses: &mut Vec<NameUse>,
    ) {
        let facts = FileFacts {
            servers: servers_of(bindings),
            imports,
        };
        let (mut found, groups) = self.registered_by_calls(root, source, &facts, uses);
        let lines: Vec<&str> = match std::str::from_utf8(source) {
            Ok(text) => text.lines().collect(),
            Err(_) => return,
        };
        self.registered_by_annotations(symbols, &lines, &groups, &mut found);
        if found.is_empty() {
            return;
        }
        let named = Named::new(uses, calls, symbols);
        let byte_lines = LazyCell::new(|| source.split(|byte| *byte == b'\n').collect::<Vec<_>>());
        let mut runs = Vec::new();
        for registered in &found {
            for handler in &registered.handlers {
                let has_receiver = |call: &CallReference| !has_no_receiver(call, &byte_lines);
                note_handler(registered, handler, &named, has_receiver, &mut runs);
            }
        }
        uses.extend(runs);
        let mut known = HashSet::new();
        for route in found.iter().filter(|found| found.how == How::Route) {
            if known.insert((route.name.as_str(), route.lines.0)) {
                symbols.push(route.symbol(&lines));
            }
        }
    }

    /// The text of a node that can be a name: nothing for a long one, such as
    /// the chain of calls that a call ends.
    fn name_text<'t>(&self, node: Node<'t>, source: &'t [u8]) -> &'t str {
        match node.byte_range().len() {
            0..=200 => self.node_text(node, source),
            _ => "",
        }
    }

    /// The call `node` is, in any of the languages with known frameworks.
    fn call_at<'t>(&self, node: Node<'t>, source: &'t [u8]) -> Option<Call<'t>> {
        let field = |name| node.child_by_field_name(name);
        let last_child = |node: Node<'t>| {
            let cursor = &mut node.walk();
            node.named_children(cursor).last()
        };
        let mut named_by = None;
        let (receiver, word) = match node.kind() {
            "call_expression" | "call" | "invocation_expression" if field("function").is_some() => {
                let function = field("function")?;
                let member = |of, name| {
                    let of = function.child_by_field_name(of);
                    Some((of, function.child_by_field_name(name)?))
                };
                match function.kind() {
                    "member_expression" => member("object", "property")?,
                    "attribute" => member("object", "attribute")?,
                    "selector_expression" => member("operand", "field")?,
                    "field_expression" => member("value", "field")?,
                    "scoped_identifier" => member("path", "name")?,
                    "member_access_expression" => member("expression", "name")?,
                    "identifier" => (None, function),
                    _ => return None,
                }
            }
            // Kotlin; a lambda behind the call is in a call around it.
            "call_expression" => {
                let mut called = node.named_child(0)?;
                if called.kind() == "call_expression" {
                    named_by = Some(called);
                    called = called.named_child(0)?;
                }
                match called.kind() {
                    "identifier" | "simple_identifier" => (None, called),
                    "navigation_expression" => (called.named_child(0), last_child(called)?),
                    _ => return None,
                }
            }
            "call" => (field("receiver"), field("method")?),
            "method_invocation" | "member_call_expression" => (field("object"), field("name")?),
            "scoped_call_expression" => (field("scope"), field("name")?),
            "function_call_expression" => (None, field("function")?),
            _ => return None,
        };
        let mut args = Vec::new();
        for call in named_by.into_iter().chain([node]) {
            let cursor = &mut call.walk();
            for part in call.named_children(cursor) {
                match part.kind() {
                    "arguments" | "argument_list" | "value_arguments" => {
                        let cursor = &mut part.walk();
                        let given = part.named_children(cursor);
                        args.extend(
                            given
                                .filter(|arg| !arg.kind().contains("comment"))
                                .filter_map(|arg| match arg.kind() {
                                    "argument" | "value_argument" => last_child(arg),
                                    _ => Some(arg),
                                }),
                        );
                    }
                    "annotated_lambda" | "do_block" | "block" => args.push(part),
                    _ => {}
                }
            }
        }
        Some(Call {
            receiver,
            word: std::str::from_utf8(&source[word.byte_range()]).ok()?,
            args,
        })
    }

    /// The content of the string literal `node`, unless the code puts a value
    /// into it. Ruby's `:articles` is one, too.
    fn literal<'t>(&self, node: Node, source: &'t [u8]) -> Option<&'t str> {
        let text = std::str::from_utf8(&source[node.byte_range()]).ok()?;
        self.literal_text(text)
    }

    fn literal_text<'t>(&self, text: &'t str) -> Option<&'t str> {
        let text = text.trim();
        if self.lang == SourceLanguage::Ruby && text.starts_with(':') {
            let word = &text[1..];
            return word
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_')
                .then_some(word);
        }
        let start = text.find(['"', '\'', '`'])?;
        let (before, quoted) = text.split_at(start);
        // `r"…"`, `@"…"`; an `f"…"` or `$"…"` has values in it.
        let is_plain = matches!(
            before,
            "" | "r" | "R" | "b" | "u" | "br" | "rb" | "@" | "r#"
        );
        let quote = quoted.chars().next()?;
        let inner = quoted
            .trim_end_matches('#')
            .strip_prefix(quote)?
            .strip_suffix(quote)?;
        let has_values = match self.lang {
            SourceLanguage::Ruby => inner.contains("#{"),
            SourceLanguage::Kotlin => inner.contains('$'),
            SourceLanguage::Php => quote == '"' && inner.contains('$'),
            SourceLanguage::Python => false,
            _ => quote == '`' && inner.contains("${"),
        };
        (is_plain && !has_values && !inner.contains([quote, '\n'])).then_some(inner)
    }
}

impl Registered {
    /// What the arguments `args` of a call register.
    fn by_arguments(name: String, how: How, args: &[Node], word_line: u32) -> Option<Self> {
        let place = |point: tree_sitter::Point| NamePosition {
            line: point.row as u32 + 1,
            column: point.column as u32,
        };
        let from = place(args.first()?.start_position());
        let to = place(args.last()?.end_position());
        Some(Registered {
            name,
            how,
            lines: (word_line.min(from.line), to.line),
            handlers: vec![Handler::Within(from, to)],
        })
    }

    /// The symbol of a route.
    fn symbol(&self, lines: &[&str]) -> ParsedSymbol {
        let (start, end) = (self.lines.0 as usize, self.lines.1 as usize);
        let code = lines.get(start.saturating_sub(1)..end.min(lines.len()));
        let code = code.unwrap_or_default();
        ParsedSymbol {
            name: self.name.clone(),
            kind: SymbolKind::Route,
            start_line: self.lines.0,
            end_line: self.lines.1,
            signature: code.first().map_or("", |line| line.trim()).to_string(),
            content: code.join("\n"),
            parent_name: None,
            metadata: None,
        }
    }
}

/// Notes in `runs` what `handler` stands for.
fn note_handler(
    registered: &Registered,
    handler: &Handler,
    named: &Named,
    has_receiver: impl Fn(&CallReference) -> bool,
    runs: &mut Vec<NameUse>,
) {
    let mut note = |name: &CallReference| {
        runs.push(NameUse {
            name: CallReference {
                caller_name: registered.name.clone(),
                ..name.clone()
            },
            how: registered.how,
        })
    };
    match handler {
        Handler::Named(name) => note(name),
        Handler::Defined(name, line) => note(&CallReference {
            callee_name: name.clone(),
            line: *line,
            name_at: Some(NamePosition {
                line: registered.lines.0,
                column: 0,
            }),
            ..CallReference::default()
        }),
        Handler::Within(from, to) => {
            for (_, used) in Named::between(&named.uses, *from, *to) {
                note(used);
            }
            named
                .calls_between(*from, *to)
                .filter(|call| call.form != CallForm::Unknown || !has_receiver(call))
                .for_each(note);
        }
    }
}

/// The HTTP method that a word of a framework stands for: `get`, `GET`,
/// `Get`, `MapGet`, `HttpGet`, `add_get`; `ANY` for all of them.
fn method_of(word: &str) -> Option<&'static str> {
    let word = ["Map", "Http", "add_"]
        .iter()
        .find_map(|prefix| word.strip_prefix(prefix))
        .unwrap_or(word);
    Some(match word.to_ascii_lowercase().as_str() {
        "get" => "GET",
        "post" => "POST",
        "put" => "PUT",
        "patch" => "PATCH",
        "delete" | "del" => "DELETE",
        "head" => "HEAD",
        "options" => "OPTIONS",
        "all" | "any" => "ANY",
        _ => return None,
    })
}

/// `path` below `prefix`: `/api` and `users/:id` are `/api/users/:id`.
/// Empty when both are.
fn join(prefix: &str, path: &str) -> String {
    let path = path.trim_start_matches('^').trim_start_matches('/');
    let path = path.strip_suffix('$').unwrap_or(path);
    let prefix = prefix.trim_end_matches('/');
    match (prefix.is_empty(), path.is_empty()) {
        (true, true) => String::new(),
        (true, false) => format!("/{path}"),
        (false, true) => prefix.to_string(),
        (false, false) => format!("{prefix}/{path}"),
    }
}

/// `GET /users/:id`
fn route_name(method: &str, path: &str) -> String {
    let slash = if path.starts_with('/') { "" } else { "/" };
    format!("{method} {slash}{path}")
}

/// Whether an argument can be a handler: a function, the name of one, or a
/// call that makes one.
fn is_handler(node: Node) -> bool {
    const PARTS: &[&str] = &[
        "function",
        "lambda",
        "closure",
        "func_literal",
        "method",
        "identifier",
        "call",
        "member",
        "attribute",
        "selector",
        "field_expression",
        "reference",
        "block",
        "array",
        "class_constant",
    ];
    PARTS.iter().any(|part| node.kind().contains(part))
}

#[cfg(test)]
mod tests {
    use super::super::ExpressionStep;
    use super::*;

    /// The routes and events of `source`, each with its line and what runs
    /// for it, and the events it sends.
    fn registered(lang: SourceLanguage, source: &str) -> Vec<String> {
        let parsed = SourceParser::new(lang).unwrap().parse(source).unwrap();
        let mut found: Vec<(u32, String)> = Vec::new();
        for route in parsed
            .symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Route)
        {
            found.push((route.start_line, route.name.clone()));
        }
        for used in &parsed.name_uses {
            let name = &used.name;
            match used.how {
                How::Event if name.callee_name.is_empty() => {
                    found.push((used.line(), format!("sends {}", name.caller_name)));
                }
                How::Route | How::Event => {
                    let class = match name.chain.as_deref() {
                        Some([ExpressionStep::Ident(class), ..]) => format!("{class}."),
                        Some([ExpressionStep::Path(names), ..]) => names.join("::") + "::",
                        _ => String::new(),
                    };
                    let to = format!("{} -> {class}{}", name.caller_name, name.callee_name);
                    let known = found
                        .iter_mut()
                        .find(|(line, known)| *known == name.caller_name && *line <= used.line());
                    match known {
                        Some((_, known)) => *known = to,
                        None => found.push((used.line(), to)),
                    }
                }
                _ => {}
            }
        }
        found.sort();
        found.dedup();
        found
            .into_iter()
            .map(|(line, text)| format!("{line}: {text}"))
            .collect()
    }

    #[test]
    fn routes_of_typescript_servers() {
        let source = r#"
import express from "express";
const users = express.Router();
users.get("/:id", auth, showUser);
users.route("/").get(list).post(validate(schema), create);
app.delete("/users/:id", async (req, res) => {
  await removeUser(req.params.id);
});
const api = new Hono();
api.get("/health", (c) => c.text("ok"));
fastify.route({ method: "PUT", url: "/users/:id", handler: update });
axios.get("/users", config);
client.get("/users", render);
app.get("view engine");
request(app).get("/users", done);
"#;
        assert_eq!(
            registered(SourceLanguage::TypeScript, source),
            [
                "4: GET /:id -> auth",
                "4: GET /:id -> showUser",
                "5: GET / -> list",
                "5: POST / -> create",
                "5: POST / -> schema",
                "5: POST / -> validate",
                "6: DELETE /users/:id -> removeUser",
                "7: DELETE /users/:id -> req.id",
                "10: GET /health -> c.text",
                "11: PUT /users/:id -> update",
            ]
        );
    }

    #[test]
    fn routes_by_annotation() {
        let nest = r#"
@Controller("articles")
export class ArticleController {
  @Get(":slug/comments")
  async comments(@Param("slug") slug: string) {}
  @Post() create() {}
  helper() {}
}
class Client { @Get("/x") fetch() {} }
"#;
        assert_eq!(
            registered(SourceLanguage::TypeScript, nest),
            [
                "4: GET /articles/:slug/comments -> comments",
                "6: POST /articles -> create",
            ]
        );
        let spring = r#"
@RestController
@RequestMapping(path = "/articles/{slug}")
@AllArgsConstructor
public class ArticleApi {
  @GetMapping
  public ResponseEntity<?> article(@PathVariable("slug") String slug) { return null; }

  @RequestMapping(value = {"/a", "/b"}, method = RequestMethod.POST)
  public void both() {}
  @Override public String toString() { return ""; }
}
@FeignClient("users") interface Users { @GetMapping("/users") List<User> all(); }
interface Retrofit { @GET("users/{id}") Call<User> user(@Path("id") int id); }
@Path("/orders") class Orders { @GET @Path("/{id}") public Order find() { return null; } }
"#;
        assert_eq!(
            registered(SourceLanguage::Java, spring),
            [
                "6: GET /articles/{slug} -> article",
                "9: POST /articles/{slug}/a -> both",
                "9: POST /articles/{slug}/b -> both",
                "15: GET /orders/{id} -> find",
            ]
        );
        let csharp = r#"
[ApiController]
[Route("api/[controller]")]
public class UsersController : Controller {
    [HttpGet("{id}")]
    public User Get(int id) => null;
    [HttpPost, Route("login")]
    public void Login() {}
}
"#;
        assert_eq!(
            registered(SourceLanguage::CSharp, csharp),
            [
                "5: GET /api/users/{id} -> Get",
                "7: POST /api/users/login -> Login"
            ]
        );
        let symfony = r#"<?php
#[Route('/blog')]
class BlogController {
    #[Route('/{page}', name: 'blog_list', methods: ['GET', 'HEAD'])]
    public function list(int $page): Response {}
}
"#;
        assert_eq!(
            registered(SourceLanguage::Php, symfony),
            [
                "4: GET /blog/{page} -> list",
                "4: HEAD /blog/{page} -> list"
            ]
        );
        let actix = "#[get(\"/users/{id}\")]\nasync fn show() {}\n#[test]\nfn checks() {}\n";
        assert_eq!(
            registered(SourceLanguage::Rust, actix),
            ["1: GET /users/{id} -> show"]
        );
    }

    #[test]
    fn routes_of_python_servers() {
        let source = r#"
bp = Blueprint("auth", __name__, url_prefix="/auth")

@bp.route("/login", methods=("GET", "POST"))
def login():
    pass

@router.get("/users/{id}", response_model=User)
async def show(id):
    pass

@app.route("/")
@cached
def index():
    pass

@mock.patch("module.name")
def test(): pass

urlpatterns = [
    path("articles/", views.index, name="index"),
    re_path(r"^articles/(?P<slug>[-\w]+)$", ArticleView.as_view()),
    path("admin/", include(admin_urls)),
]
router.register(r"tags", TagViewSet)
app.add_url_rule("/stats", view_func=stats)
web.get("/ping", ping)
requests.get("/users", params)
blog.add_post("first post", author)
"#;
        assert_eq!(
            registered(SourceLanguage::Python, source),
            [
                "4: GET /auth/login -> login",
                "4: POST /auth/login -> login",
                "8: GET /users/{id} -> show",
                "12: GET / -> index",
                "21: ANY /articles/ -> views.index",
                "22: ANY /articles/(?P<slug>[-\\w]+) -> ArticleView",
                "25: ANY /tags -> TagViewSet",
                "26: ANY /stats -> stats",
                "27: GET /ping -> ping",
            ]
        );
    }

    #[test]
    fn routes_of_go_servers() {
        let source = r#"package main
import "github.com/go-chi/chi/v5"
func routes(r *gin.Engine, h *Handler) {
	v1 := r.Group("/v1")
	v1.GET("/users/:id", auth(), h.Show)
	r.Group("/v2").POST("", create)
	http.HandleFunc("/health", health)
	mux.HandleFunc("PUT /users/{id}", update)
	m.HandleFunc("/items", items).Methods("DELETE")
	r.Route("/articles", func(r chi.Router) {
		r.Get("/{slug}", article)
		r.Post("/", func(w http.ResponseWriter, q *http.Request) { store(q) })
	})
	http.Get("/x")
	cache.Set("/x", value)
}
func admin(r *gin.Engine) {
	g := r.Group("/admin")
	g.GET("/users", users)
}
func public(g *gin.RouterGroup) { g.GET("/about", about) }
"#;
        assert_eq!(
            registered(SourceLanguage::Go, source),
            [
                "5: GET /v1/users/:id -> auth",
                "5: GET /v1/users/:id -> h.Show",
                "6: POST /v2 -> create",
                "7: ANY /health -> health",
                "8: PUT /users/{id} -> update",
                "9: DELETE /items -> items",
                "11: GET /articles/{slug} -> article",
                "12: POST /articles -> store",
                "19: GET /admin/users -> users",
                "21: GET /about -> about",
            ]
        );
    }

    #[test]
    fn routes_of_rust_servers() {
        let source = r#"
fn router() -> Router {
    Router::new()
        .route("/users", get(list_users).post(create_user))
        .route("/users/:id", get(|| async { find_user().await }))
}
fn config(cfg: &mut ServiceConfig) {
    cfg.service(web::scope("/api").route("/ping", web::get().to(ping)));
    cfg.service(web::resource("/me").route(web::put().to(update_me)));
    cfg.service(web::scope("/tags").route("", get().to(app::tags::controllers::index)));
    cfg.service(web::scope("/users").service(web::scope("/{id}").route("", delete().to(ban))));
}
"#;
        assert_eq!(
            registered(SourceLanguage::Rust, source),
            [
                "4: GET /users -> list_users",
                "4: POST /users -> create_user",
                "5: GET /users/:id -> find_user",
                "8: GET /api/ping -> ping",
                "9: PUT /me -> update_me",
                "10: GET /tags -> app::tags::controllers::index",
                "11: DELETE /users/{id} -> ban",
            ]
        );
    }

    #[test]
    fn routes_of_ruby_servers() {
        let rails = r#"
Rails.application.routes.draw do
  concern(:commentable) { resources :comments }
  root "home#index"
  get "/login" => "login#index"
  post "articles/preview", to: "articles#preview"
  namespace :api do
    resources :articles, only: [:index, :show] do
      get :feed, on: :collection
      member { get :preview }
      resource :favorite, only: [:create]
      get :audit
    end
    resources :stories, param: :slug, path: "s", except: [:index, :new, :edit, :create] do
      resources :comments, only: :destroy
    end
  end
end
"#;
        assert_eq!(
            registered(SourceLanguage::Ruby, rails),
            [
                "4: GET / -> HomeController.index",
                "5: GET /login -> LoginController.index",
                "6: POST /articles/preview -> ArticlesController.preview",
                "8: GET /api/articles -> Api::ArticlesController.index",
                "8: GET /api/articles/:id -> Api::ArticlesController.show",
                "9: GET /api/articles/feed -> Api::ArticlesController.feed",
                "10: GET /api/articles/:id/preview -> Api::ArticlesController.preview",
                "11: POST /api/articles/:article_id/favorite -> Api::FavoritesController.create",
                "12: GET /api/articles/:article_id/audit -> Api::ArticlesController.audit",
                "14: DELETE /api/s/:slug -> Api::StoriesController.destroy",
                "14: GET /api/s/:slug -> Api::StoriesController.show",
                "14: PATCH /api/s/:slug -> Api::StoriesController.update",
                "15: DELETE /api/s/:story_slug/comments/:id -> Api::CommentsController.destroy",
            ]
        );
        let sinatra = "get '/users/:id' do\n  find_user(params[:id])\nend\nget 'x'\n";
        assert_eq!(
            registered(SourceLanguage::Ruby, sinatra),
            ["1: GET /users/:id -> find_user"]
        );
    }

    #[test]
    fn routes_of_php_csharp_and_kotlin_servers() {
        let php = r#"<?php
Route::prefix('api')->group(function () {
    Route::get('/users/{id}', [UserController::class, 'show']);
    Route::post('login', 'Auth\LoginController@login');
    Route::resource('articles', ArticleController::class, ['only' => ['index']]);
});
$app->post('/users', RegisterController::class . ':register')->setName('register');
Route::group(['prefix' => 'admin'], function () { Route::get('stats', 'StatsController@index'); });
$app->group('/v1', function () { $this->put('/me', UpdateMe::class); });
$cache->get('/x', $default);
$this->get('/x', $headers);
"#;
        assert_eq!(
            registered(SourceLanguage::Php, php),
            [
                "3: GET /api/users/{id} -> UserController.show",
                "4: POST /api/login -> LoginController.login",
                "5: ANY /api/articles -> ArticleController",
                "7: POST /users -> RegisterController.register",
                "8: GET /admin/stats -> StatsController.index",
                "9: PUT /v1/me -> UpdateMe",
            ]
        );
        let csharp = r#"
var users = app.MapGroup("/users");
users.MapGet("/{id}", (int id) => Find(id));
app.MapPost("/login", Login);
"#;
        assert_eq!(
            registered(SourceLanguage::CSharp, csharp),
            [
                "3: GET /users/{id} -> Find",
                "3: GET /users/{id} -> id",
                "4: POST /login -> Login",
            ]
        );
        let kotlin = r#"
fun Application.module() {
    routing {
        route("/users") {
            get("/{id}") { show(call) }
            authenticate("jwt") { post { create(call) } }
        }
        get("/health", ::health)
        get("/page") { call.respondHtml { head { title() } } }
    }
    client.get("/users") { header("a", "b") }
}
"#;
        assert_eq!(
            registered(SourceLanguage::Kotlin, kotlin),
            [
                "5: GET /users/{id} -> show",
                "6: POST /users -> create",
                "8: GET /health -> health",
                "9: GET /page -> head",
                "9: GET /page -> title",
            ]
        );
    }

    #[test]
    fn events_by_their_names() {
        let source = r#"
class Users {
  @OnEvent("user.deleted") forget(user) {}
  create(user) { this.bus.emit("user.created", user); this.emit("close"); }
}
bus.on("user.created", sendWelcome);
bus.on("userRenamed", (user) => { reindex(user); });
socket.on("data", read);
ipcMain.handle("open-file", open);
ipcRenderer.invoke("open-file");
cache.handle("open-file", open);
"#;
        assert_eq!(
            registered(SourceLanguage::TypeScript, source),
            [
                "3: user.deleted -> forget",
                "4: sends user.created",
                "6: user.created -> sendWelcome",
                "7: userRenamed -> reindex",
                "9: open-file in ipcMain -> open",
                "10: sends open-file in ipcMain",
            ]
        );
        let spring = r#"
class Orders {
  void pay(Order order) { publisher.publishEvent(new OrderPaid(order)); }
  @EventListener public void ship(OrderPaid event) {}
}
"#;
        assert_eq!(
            registered(SourceLanguage::Java, spring),
            ["3: sends OrderPaid", "4: OrderPaid -> ship"]
        );
    }

    #[test]
    fn routes_by_the_place_of_a_file() {
        let routes = |path: &str, source: &str| -> Vec<String> {
            let parser = SourceParser::new(SourceLanguage::TypeScript);
            let parsed = with_routes_of(path, parser.unwrap().parse(source).unwrap());
            let routes = parsed
                .symbols
                .iter()
                .filter(|s| s.kind == SymbolKind::Route);
            routes
                .map(|route| format!("{}: {}", route.start_line, route.name))
                .collect()
        };
        let next = "import { db } from './db';\nexport async function GET() {}\nexport const POST = async () => {};\nfunction helper() {}\n";
        assert_eq!(
            routes("apps/web/app/(shop)/api/users/[id]/route.ts", next),
            ["2: GET /api/users/[id]", "3: POST /api/users/[id]"]
        );
        assert_eq!(
            routes(
                "src/routes/api/users/+server.ts",
                "export function GET() {}\n"
            ),
            ["1: GET /api/users"]
        );
        let page = "export default function handler(req, res) {}\n";
        assert_eq!(
            routes("pages/api/users/index.ts", page),
            ["1: ANY /api/users"]
        );
        assert_eq!(routes("pages/about.tsx", page), Vec::<String>::new());
        // A test registers routes to try them.
        let test = "app.get('/users', (c) => c.text('ok'));\n";
        assert_eq!(routes("src/app.ts", test), ["1: GET /users"]);
        for path in [
            "src/app.test.ts",
            "plugins/chat/test/server.ts",
            "a/chat-test.js",
        ] {
            assert_eq!(routes(path, test), Vec::<String>::new(), "{path}");
        }
    }
}
