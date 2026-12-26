//! Routes registered by a call: `router.get("/users/:id", show)`.

use super::{
    is_handler, join, method_of, route_name, Call, FileFacts, Handler, NameUse, Registered,
};
use crate::leads_to::How;
use crate::parser::{
    name_position, BindingValue, CallForm, CallReference, ExpressionStep, SourceLanguage,
    SourceParser, TypeBinding,
};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use tree_sitter::Node;

/// The variables that stand for a part of the paths: `v1` of
/// `v1 := r.Group("/v1")`.
#[derive(Default)]
pub(super) struct Groups {
    by_name: HashMap<String, Vec<Group>>,
    /// The paths before the calls of a chain, by the id of their nodes: every
    /// call of `app.get(…).get(…).get(…)` asks for the one before it.
    before: HashMap<usize, Rc<str>>,
}

struct Group {
    /// The lines of the function that the variable is in.
    lines: (u32, u32),
    path: Rc<str>,
}

impl Groups {
    /// The path that the variable `name` stands for in `line`.
    pub(super) fn get(&self, name: &str, line: u32) -> Option<&str> {
        self.named(name, line).map(|group| &*group.path)
    }

    fn named(&self, name: &str, line: u32) -> Option<&Group> {
        let is_around = |group: &&Group| group.lines.0 <= line && line <= group.lines.1;
        let around = self.by_name.get(name)?.iter().filter(is_around);
        around.min_by_key(|group| group.lines.1 - group.lines.0)
    }

    /// Notes what is assigned to the variable `name` of a function.
    fn set(&mut self, name: &str, lines: (u32, u32), path: String) {
        if path.is_empty() && !self.by_name.contains_key(name) {
            return;
        }
        let groups = self.by_name.entry(name.to_string()).or_default();
        groups.retain(|group| group.lines != lines);
        let path = path.into();
        groups.push(Group { lines, path });
    }
}

/// The variables that hold a server or its router: `const users = Router()`.
pub(super) fn servers_of(bindings: &[TypeBinding]) -> HashSet<&str> {
    let is_server = |binding: &&TypeBinding| {
        let BindingValue::Expr(steps) = &binding.value else {
            return false;
        };
        steps.iter().any(|step| match step {
            ExpressionStep::Ident(word)
            | ExpressionStep::Field(word)
            | ExpressionStep::New(word) => makes_server(word),
            _ => false,
        })
    };
    let servers = bindings.iter().filter(is_server);
    servers.map(|binding| binding.name.as_str()).collect()
}

/// What the blocks around a registration add to it.
#[derive(Clone, Default)]
struct Place {
    /// `/api`
    prefix: String,
    /// The lines of the function around it.
    function: (u32, u32),
    /// In the code that runs for a route: nothing there registers another.
    is_handler: bool,
    /// In `routes.draw do … end` of Ruby on Rails.
    is_rails: bool,
    /// The controller of the `resources` around it.
    controller: Option<String>,
    /// The module that `namespace` puts the controllers in: `Api::`.
    module: String,
    resource: Option<Resource>,
}

/// The paths of Rails' `resources :articles`.
#[derive(Clone)]
struct Resource {
    /// `/articles`
    all: String,
    /// `/articles/:id`
    one: String,
    /// `/articles/:article_id`, before what is nested in it.
    around: String,
    /// `articles`
    controller: String,
    /// The module of its controller: `Api::`.
    module: String,
}

/// What `resources` routes to: the action, its method, whether it is about one
/// of them, and the rest of its path.
const RESOURCE_ACTIONS: &[(&str, &str, bool, &str)] = &[
    ("index", "GET", false, ""),
    ("create", "POST", false, ""),
    ("new", "GET", false, "new"),
    ("show", "GET", true, ""),
    ("edit", "GET", true, "edit"),
    ("update", "PATCH", true, ""),
    ("destroy", "DELETE", true, ""),
];

/// Whether `call` puts its path before those of the calls behind it:
/// `Route::prefix("/api")->get(…)`, `r.Group("/v1").GET(…)`.
fn holds_path(lang: SourceLanguage, call: &Call) -> bool {
    match lang {
        SourceLanguage::Go => call.word == "Group",
        SourceLanguage::CSharp => call.word == "MapGroup",
        SourceLanguage::Php => call.word == "prefix",
        SourceLanguage::Rust => matches!(call.word, "scope" | "resource"),
        // Hono's `route("/users", users)` adds an app and stays where it is.
        _ => call.word == "basePath" || (call.word == "route" && call.args.len() == 1),
    }
}

/// Words that put their path before those of the block they are given.
const PATH_BLOCKS: &[&str] = &["Group", "Route", "group", "nest", "path", "route", "scope"];

impl SourceParser {
    /// The routes and listeners that calls register, and the groups of
    /// paths. Notes the events that the code sends in `uses`.
    pub(super) fn registered_by_calls(
        &self,
        root: Node,
        source: &[u8],
        facts: &FileFacts,
        uses: &mut Vec<NameUse>,
    ) -> (Vec<Registered>, Groups) {
        let mut found = Vec::new();
        let mut groups = Groups::default();
        let mut servers = HashMap::new();
        let file = Place {
            function: (0, u32::MAX),
            ..Place::default()
        };
        let mut open = vec![(root, Rc::new(file))];
        while let Some((node, mut place)) = open.pop() {
            if is_function(node) {
                let last = node.end_position().row as u32 + 1;
                place = Rc::new(Place {
                    function: (node.start_position().row as u32 + 1, last),
                    ..(*place).clone()
                });
            }
            self.note_group(node, source, &place, &mut groups);
            let mut inside = None;
            if let Some(call) = self.call_at(node, source) {
                let line = node.start_position().row as u32 + 1;
                // A chain starts long before its last call.
                let line = call
                    .args
                    .first()
                    .map_or(line, |arg| line.max(arg.start_position().row as u32 + 1));
                inside = self.place_inside(&call, source, &place, &mut groups);
                if !place.is_handler {
                    let asked = (&mut groups, &mut servers);
                    let routes = self.routes_of(node, &call, line, source, &place, asked, facts);
                    if inside.is_none() && !routes.is_empty() {
                        inside = Some(Rc::new(Place {
                            is_handler: true,
                            ..(*place).clone()
                        }));
                    }
                    found.extend(routes);
                }
                self.note_event(&call, line, source, &mut found, uses);
            }
            let first = open.len();
            let cursor = &mut node.walk();
            for child in node.named_children(cursor) {
                let is_given = matches!(
                    child.kind(),
                    "arguments" | "argument_list" | "annotated_lambda" | "do_block" | "block"
                );
                let place = inside.as_ref().filter(|_| is_given).unwrap_or(&place);
                open.push((child, Rc::clone(place)));
            }
            open[first..].reverse();
        }
        (found, groups)
    }

    /// Notes the path that a variable stands for from here on.
    fn note_group(&self, node: Node, source: &[u8], place: &Place, groups: &mut Groups) {
        let (name, value) = match node.kind() {
            "variable_declarator" => ("name", "value"),
            "assignment" | "short_var_declaration" | "assignment_expression" => ("left", "right"),
            _ => return,
        };
        let Some(name) = node.child_by_field_name(name) else {
            return;
        };
        // C# has the value as the last child, Go a list of values.
        let value = node
            .child_by_field_name(value)
            .or_else(|| node.named_child(1));
        let value = value.map(|value| match value.kind() {
            "expression_list" => value.named_child(0).unwrap_or(value),
            _ => value,
        });
        let name = self.name_text(name, source);
        let path = value.map(|value| self.base_path(value, source, groups));
        let path = match path.filter(|path| !path.is_empty()) {
            Some(path) => join(&place.prefix, &path),
            None => String::new(),
        };
        groups.set(name, place.function, path);
    }

    /// The path that the receiver of a call puts before its own.
    fn base_path(&self, receiver: Node, source: &[u8], groups: &mut Groups) -> Rc<str> {
        // The calls of the chain, the last one first.
        let mut chain = Vec::new();
        let mut next = Some(receiver);
        let mut base: Rc<str> = "".into();
        while let Some(node) = next {
            if let Some(known) = groups.before.get(&node.id()) {
                base = Rc::clone(known);
                break;
            }
            let Some(call) = self.call_at(node, source) else {
                let line = node.start_position().row as u32 + 1;
                if let Some(group) = groups.named(self.name_text(node, source), line) {
                    base = Rc::clone(&group.path);
                }
                break;
            };
            let first = call.args.first();
            // `Blueprint("auth", __name__, url_prefix="/auth")`
            let by_name = call.args.iter().find_map(|arg| {
                let name = arg.child_by_field_name("name")?;
                let is_prefix = matches!(self.node_text(name, source), "url_prefix" | "prefix");
                self.literal(
                    arg.child_by_field_name("value").filter(|_| is_prefix)?,
                    source,
                )
            });
            let held = first.filter(|_| holds_path(self.lang, &call));
            chain.push((node.id(), by_name.or_else(|| self.literal(*held?, source))));
            next = call.receiver;
        }
        for (id, path) in chain.into_iter().rev() {
            if let Some(path) = path {
                base = join(&base, &join("", path)).into();
            }
            groups.before.insert(id, Rc::clone(&base));
        }
        base
    }

    /// What the block that `call` is given is in; `None` when the call says
    /// nothing about it.
    fn place_inside(
        &self,
        call: &Call,
        source: &[u8],
        place: &Place,
        groups: &mut Groups,
    ) -> Option<Rc<Place>> {
        if self.lang == SourceLanguage::Ruby {
            return self.rails_place(call, source, place);
        }
        // actix: `web::scope("/users").service(web::scope("/{id}").route(…))`
        let is_service = self.lang == SourceLanguage::Rust && call.word == "service";
        let takes_block = is_service || PATH_BLOCKS.contains(&call.word);
        let given = call.args.last()?.kind();
        let is_block = ["func", "lambda", "closure", "call"]
            .iter()
            .any(|k| given.contains(k));
        if !takes_block || !is_block {
            return None;
        }
        let before = call.receiver.map(|r| self.base_path(r, source, groups));
        let before = before.map_or(String::new(), |before| before.to_string());
        // Laravel: `Route::group(['prefix' => 'admin'], …)`
        let own = self.literal(call.args[0], source).or_else(|| {
            let (_, prefix) = self
                .node_text(call.args[0], source)
                .split_once("'prefix' =>")?;
            self.literal_text(prefix.split([',', ']']).next()?)
        });
        let own = own.map_or(before.clone(), |own| join(&before, own));
        (!own.is_empty()).then(|| {
            Rc::new(Place {
                prefix: join(&place.prefix, &own),
                ..place.clone()
            })
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn routes_of(
        &self,
        node: Node,
        call: &Call,
        line: u32,
        source: &[u8],
        place: &Place,
        (groups, servers): (&mut Groups, &mut HashMap<usize, bool>),
        facts: &FileFacts,
    ) -> Vec<Registered> {
        let base = call.receiver.map(|r| self.base_path(r, source, groups));
        let base = base.as_deref().unwrap_or_default();
        let named =
            |method: &str, path: &str| route_name(method, &join(&place.prefix, &join(base, path)));
        let literal = |index: usize| self.literal(*call.args.get(index)?, source);
        let registered = |method: &str, path: &str, args: &[Node]| {
            Registered::by_arguments(named(method, path), How::Route, args, line)
        };
        let last = call.args.last().copied().filter(|last| is_handler(*last));
        let found = match self.lang {
            SourceLanguage::TypeScript
            | SourceLanguage::Tsx
            | SourceLanguage::JavaScript
            | SourceLanguage::Vue
            | SourceLanguage::Svelte => {
                let Some(receiver) = call.receiver else {
                    return Vec::new();
                };
                if call.word == "route" {
                    return self
                        .route_object(call, line, source, &named)
                        .into_iter()
                        .collect();
                }
                let is_word = call.word.starts_with(|c: char| c.is_lowercase());
                let method = method_of(call.word).filter(|_| is_word && last.is_some());
                method
                    .filter(|_| self.is_server(receiver, source, facts, servers))
                    .and_then(|method| match literal(0) {
                        Some(path) if path.starts_with(['/', '*']) => {
                            registered(method, path, call.args.get(1..)?)
                        }
                        Some(_) => None,
                        // `router.route("/users").get(list)`
                        None if !self.has_route(receiver, source) => None,
                        None => registered(method, "", &call.args),
                    })
            }
            SourceLanguage::Python => return self.python_routes(node, call, line, source, &named),
            SourceLanguage::Go => return self.go_routes(node, call, line, source, facts, &named),
            SourceLanguage::Rust => return self.rust_routes(call, line, source, &named),
            SourceLanguage::Ruby => return self.ruby_routes(call, line, source, place),
            SourceLanguage::Php => return self.php_routes(call, line, source, &named),
            SourceLanguage::CSharp => match (call.word, literal(0)) {
                ("Map", Some(path)) => last.and_then(|_| registered("ANY", path, &call.args[1..])),
                (word, Some(path)) if word.starts_with("Map") => {
                    let method = method_of(word).filter(|_| last.is_some());
                    method.and_then(|method| registered(method, path, call.args.get(1..)?))
                }
                _ => None,
            },
            // Ktor, Javalin, Spark, the functional routes of Spring.
            SourceLanguage::Kotlin | SourceLanguage::Java => {
                let given = last.filter(|last| {
                    let kind = last.kind();
                    kind.contains("lambda") || kind.contains("reference")
                });
                // `client.get("/users") { … }` looks the same.
                let is_ours = call.receiver.is_none_or(|receiver| {
                    let is_upper = call.word.starts_with(|c: char| c.is_uppercase());
                    is_upper || names_server(self.name_text(receiver, source))
                });
                let method = method_of(call.word).filter(|_| is_ours);
                method
                    .zip(given)
                    .and_then(|(method, given)| match literal(0) {
                        // `GET("/users", accept(JSON), handler::list)`
                        Some(path) if path.starts_with('/') || call.receiver.is_none() => {
                            registered(method, path, &[given])
                        }
                        // `route("/users") { get { … } }`
                        None if call.receiver.is_none() && !place.prefix.is_empty() => {
                            registered(method, "", &[given])
                        }
                        _ => None,
                    })
            }
            _ => None,
        };
        found.into_iter().collect()
    }

    /// Whether the chain of calls before a call names its path:
    /// `router.route("/users").get(list)`.
    fn has_route(&self, receiver: Node, source: &[u8]) -> bool {
        let calls = std::iter::successors(self.call_at(receiver, source), |call| {
            self.call_at(call.receiver?, source)
        });
        // A path has one handler per method.
        let calls = calls.take(16);
        let mut calls =
            calls.take_while(|call| method_of(call.word).is_some() || call.word == "route");
        calls.any(|call| call.word == "route")
    }

    /// Fastify and hapi: `server.route({ method: "GET", url: "/users", handler })`.
    fn route_object(
        &self,
        call: &Call,
        line: u32,
        source: &[u8],
        named: &dyn Fn(&str, &str) -> String,
    ) -> Option<Registered> {
        let object = call.args.first().filter(|arg| arg.kind() == "object")?;
        let entry = |names: &[&str]| {
            let cursor = &mut object.walk();
            let mut entries = object.named_children(cursor);
            entries.find_map(|entry| {
                let key = entry.child_by_field_name("key")?;
                let value = entry.child_by_field_name("value")?;
                let is_named = names.contains(&self.node_text(key, source));
                is_named.then(|| self.literal(value, source))?
            })
        };
        let path = entry(&["url", "path"])?;
        let method = entry(&["method"]).and_then(method_of).unwrap_or("ANY");
        Registered::by_arguments(named(method, path), How::Route, &call.args, line)
    }

    /// Whether requests go to `receiver`: an app or router by its name or by
    /// what it was made with. A client has the same words (`api.get("/users")`).
    fn is_server(
        &self,
        receiver: Node,
        source: &[u8],
        facts: &FileFacts,
        known: &mut HashMap<usize, bool>,
    ) -> bool {
        // The nodes from the receiver to what the chain of calls starts with.
        let mut chain = Vec::new();
        let mut node = receiver;
        let is_server = loop {
            if let Some(known) = known.get(&node.id()) {
                break *known;
            }
            chain.push(node.id());
            let field = |name| node.child_by_field_name(name);
            let next = match node.kind() {
                "call_expression" => {
                    let function = field("function");
                    if function.is_some_and(|f| makes_server(self.name_text(f, source))) {
                        break true;
                    }
                    function.filter(|function| function.kind() == "member_expression")
                }
                "new_expression" => {
                    let made = field("constructor");
                    break made.is_some_and(|made| makes_server(self.name_text(made, source)));
                }
                "member_expression" => {
                    let object = field("object");
                    // `this.router`, not `app.locals`
                    if object.is_some_and(|object| object.kind() == "this") {
                        let name = field("property").map(|p| self.name_text(p, source));
                        break name.is_some_and(names_server);
                    }
                    object
                }
                "identifier" => {
                    let name = self.name_text(node, source);
                    break names_server(name) || facts.servers.contains(name);
                }
                _ => None,
            };
            match next {
                Some(next) => node = next,
                None => break false,
            }
        };
        known.extend(chain.into_iter().map(|id| (id, is_server)));
        is_server
    }

    fn python_routes(
        &self,
        node: Node,
        call: &Call,
        line: u32,
        source: &[u8],
        named: &dyn Fn(&str, &str) -> String,
    ) -> Vec<Registered> {
        let literal = |index: usize| self.literal(*call.args.get(index)?, source);
        let receiver = call
            .receiver
            .map_or("", |receiver| self.name_text(receiver, source));
        let is_listed = || node.parent().is_some_and(|parent| parent.kind() == "list");
        let (method, path, handler) = match (call.word, receiver) {
            ("path" | "re_path" | "url", "") if is_listed() => ("ANY", literal(0), 1),
            ("Route" | "APIRoute" | "WebSocketRoute", "") => ("ANY", literal(0), 1),
            ("register", receiver) if receiver.ends_with("router") => ("ANY", literal(0), 1),
            ("add_resource", _) => ("ANY", literal(1), 0),
            ("add_url_rule" | "add_route" | "add_api_route" | "add_websocket_route", _) => {
                ("ANY", literal(0), 1)
            }
            (word, receiver) if word.starts_with("add_") || receiver == "web" => {
                match method_of(word) {
                    Some(method) => (method, literal(0), 1),
                    None => return Vec::new(),
                }
            }
            _ => return Vec::new(),
        };
        let is_relative = matches!(call.word, "path" | "re_path" | "url" | "register");
        let path = path.filter(|path| is_relative || path.starts_with('/'));
        let (Some(path), Some(given)) = (path, call.args.get(handler)) else {
            return Vec::new();
        };
        let is_include = |node: Node| {
            self.call_at(node, source)
                .is_some_and(|c| c.word == "include")
        };
        if is_include(*given) || (!is_handler(*given) && given.kind() != "keyword_argument") {
            return Vec::new();
        }
        let methods = call.args.iter().find_map(|arg| {
            let name = arg.child_by_field_name("name")?;
            let is_methods = self.node_text(name, source) == "methods";
            let value = arg.child_by_field_name("value").filter(|_| is_methods)?;
            Some(self.methods_in(self.node_text(value, source)))
        });
        let args = if handler == 0 {
            &call.args[..1]
        } else {
            &call.args[handler..]
        };
        let mut found = Vec::new();
        for method in methods.unwrap_or_else(|| vec![method]) {
            let name = named(method, path);
            found.extend(Registered::by_arguments(name, How::Route, args, line));
        }
        // `ArticleView.as_view()`: the class handles it.
        let as_view = self
            .call_at(*given, source)
            .filter(|call| call.word == "as_view");
        if let Some(view) = as_view.and_then(|call| self.name_of(call.receiver?, source)) {
            for route in &mut found {
                route.handlers = vec![Handler::Named(view.clone())];
            }
        }
        found
    }

    /// The HTTP methods that `text` has as string literals.
    pub(super) fn methods_in(&self, text: &str) -> Vec<&'static str> {
        let words = text.split(['"', '\'']).skip(1).step_by(2);
        words.filter_map(method_of).collect()
    }

    /// `views.ArticleList` or `ArticleList` as a name to look up.
    fn name_of(&self, node: Node, source: &[u8]) -> Option<CallReference> {
        let mut words = self.node_text(node, source).split('.');
        let name = words.next_back()?.to_string();
        let mut chain: Vec<ExpressionStep> = Vec::new();
        for (index, word) in words.enumerate() {
            chain.push(match index {
                0 => ExpressionStep::Ident(word.to_string()),
                _ => ExpressionStep::Field(word.to_string()),
            });
        }
        let has_receiver = !chain.is_empty();
        chain.extend([ExpressionStep::Field(name.clone()), ExpressionStep::Call]);
        Some(CallReference {
            line: node.start_position().row as u32 + 1,
            name_at: name_position(node, &name, source),
            callee_name: name,
            chain: has_receiver.then_some(chain),
            form: if has_receiver {
                CallForm::Member
            } else {
                CallForm::Bare
            },
            ..CallReference::default()
        })
    }

    /// net/http, gin, echo, chi, fiber, gorilla/mux.
    fn go_routes(
        &self,
        node: Node,
        call: &Call,
        line: u32,
        source: &[u8],
        facts: &FileFacts,
        named: &dyn Fn(&str, &str) -> String,
    ) -> Vec<Registered> {
        let literal = |index: usize| self.literal(*call.args.get(index)?, source);
        let is_path = |path: &&str| path.starts_with('/');
        let is_given = call.args.len() > 1 && call.args.last().is_some_and(|a| is_handler(*a));
        if call.receiver.is_none() || !is_given {
            return Vec::new();
        }
        let is_upper = call.word.chars().all(|c| c.is_ascii_uppercase());
        // `client.Get("/users", …)` looks the same.
        let has_router = || {
            let mut modules = facts
                .imports
                .iter()
                .map(|import| import.source_module.as_str());
            modules.any(|m| {
                ["/chi", "/fiber", "/iris", "/echo", "/gin"]
                    .iter()
                    .any(|f| m.contains(f))
            })
        };
        let found = match (call.word, literal(0)) {
            ("Handle" | "HandleFunc", Some(pattern)) => match pattern.split_once(' ') {
                // `mux.HandleFunc("GET /users/{id}", show)`
                Some((method, path)) => method_of(method).map(|method| (method, path, 1)),
                None if method_of(pattern).is_some() => {
                    method_of(pattern).and_then(|method| Some((method, literal(1)?, 2)))
                }
                None => {
                    // gorilla: `r.HandleFunc("/users", list).Methods("GET")`
                    let chained = node.parent().and_then(|member| {
                        let word = member.child_by_field_name("field")?;
                        let is_methods = self.node_text(word, source) == "Methods";
                        self.call_at(member.parent().filter(|_| is_methods)?, source)
                    });
                    let method = chained
                        .and_then(|call| method_of(self.literal(*call.args.first()?, source)?));
                    Some((method.unwrap_or("ANY"), pattern, 1)).filter(|(_, path, _)| is_path(path))
                }
            },
            ("Method" | "MethodFunc", Some(method)) => {
                method_of(method).and_then(|method| Some((method, literal(1)?, 2)))
            }
            (word, Some(path)) if is_upper && (path.is_empty() || is_path(&path)) => {
                method_of(word).map(|method| (method, path, 1))
            }
            (word, Some(path)) if is_path(&path) && word.starts_with(char::is_uppercase) => {
                method_of(word)
                    .filter(|_| has_router())
                    .map(|method| (method, path, 1))
            }
            _ => None,
        };
        let registered = found.and_then(|(method, path, from)| {
            let args = call.args.get(from..)?;
            Registered::by_arguments(named(method, path), How::Route, args, line)
        });
        registered.into_iter().collect()
    }

    /// axum's `.route("/users", get(list).post(create))`, actix-web's
    /// `.route("/users", web::get().to(list))` and
    /// `resource("/users").route(web::get().to(list))`.
    fn rust_routes(
        &self,
        call: &Call,
        line: u32,
        source: &[u8],
        named: &dyn Fn(&str, &str) -> String,
    ) -> Vec<Registered> {
        let (path, given) = match (call.word, call.args.as_slice()) {
            ("route", [path, given]) if call.receiver.is_some() => {
                (self.literal(*path, source), given)
            }
            ("route", [given]) if !named("", "").ends_with(" /") => (Some(""), given),
            _ => return Vec::new(),
        };
        let Some(path) = path else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let mut node = Some(*given);
        let mut handler = Vec::new();
        while let Some(part) = node.and_then(|node| self.call_at(node, source)) {
            if part.word == "to" {
                handler.clone_from(&part.args);
            }
            if let Some(method) = method_of(part.word) {
                // `get(list)`, else the handler is what `.to(…)` has.
                let args = if part.args.is_empty() {
                    &handler
                } else {
                    &part.args
                };
                let name = named(method, path);
                found.extend(Registered::by_arguments(name, How::Route, args, line));
            }
            node = part.receiver;
        }
        found.reverse();
        found
    }

    /// Laravel's `Route::get("/users", [UserController::class, "show"])`,
    /// Slim's `$app->get("/users", ShowUsers::class)`, Lumen's
    /// `$router->get("users", "UserController@show")`.
    fn php_routes(
        &self,
        call: &Call,
        line: u32,
        source: &[u8],
        named: &dyn Fn(&str, &str) -> String,
    ) -> Vec<Registered> {
        let receiver = call
            .receiver
            .map_or("", |receiver| self.node_text(receiver, source));
        let is_laravel = receiver.starts_with("Route::") || receiver == "Route";
        let resource = matches!(call.word, "resource" | "apiResource") && is_laravel;
        let method = if resource {
            Some("ANY")
        } else {
            method_of(call.word)
        };
        let path = call.args.first().and_then(|arg| self.literal(*arg, source));
        let (Some(method), Some(path), Some(given)) = (method, path, call.args.get(1)) else {
            return Vec::new();
        };
        let handler = match self.literal(*given, source) {
            Some(class) if resource => Some(self.named_at(*given, class, None)),
            _ => self.php_handler(*given, source),
        };
        let is_path = path.starts_with('/') || is_laravel || receiver.ends_with("router");
        let is_given = handler.is_some() || is_handler(*given);
        if receiver.is_empty() || !is_path || !is_given {
            return Vec::new();
        }
        let name = named(method, path);
        let mut found = Registered::by_arguments(name, How::Route, &call.args[1..], line);
        if let (Some(route), Some(handler)) = (&mut found, handler) {
            route.handlers.push(Handler::Named(handler));
        }
        found.into_iter().collect()
    }

    /// `ShowUsers::class`, `[UserController::class, "show"]`,
    /// `"UserController@show"`, `"UserController:show"`.
    fn php_handler(&self, node: Node, source: &[u8]) -> Option<CallReference> {
        let text = self.node_text(node, source);
        // Slim: `UserController::class . ":show"`
        if matches!(
            node.kind(),
            "array_creation_expression" | "binary_expression"
        ) {
            let (class, method) = text.trim_matches(['[', ']']).split_once("::class")?;
            let class = class.trim().rsplit('\\').next()?;
            let method = method.trim_start().strip_prefix([',', '.'])?;
            let method = self.literal_text(method)?.trim_start_matches(':');
            return Some(self.named_at(node, method, Some(class)));
        }
        let is_class = node.kind() == "class_constant_access_expression";
        if let Some(class) = text.strip_suffix("::class").filter(|_| is_class) {
            let class = class.rsplit('\\').next()?;
            return Some(self.named_at(node, class, None));
        }
        let (class, method) = self.literal(node, source)?.split_once(['@', ':'])?;
        let class = class.rsplit('\\').next()?;
        Some(self.named_at(node, method.trim_start_matches(':'), Some(class)))
    }

    /// `name`, of `class` if there is one, as the string `node` has it.
    fn named_at(&self, node: Node, name: &str, class: Option<&str>) -> CallReference {
        let start = node.start_position();
        CallReference {
            callee_name: name.to_string(),
            line: start.row as u32 + 1,
            chain: class.map(|class| {
                vec![
                    ExpressionStep::Ident(class.to_string()),
                    ExpressionStep::Field(name.to_string()),
                    ExpressionStep::Call,
                ]
            }),
            name_at: Some(crate::parser::NamePosition {
                line: start.row as u32 + 1,
                column: start.column as u32,
            }),
            ..CallReference::default()
        }
    }

    // --- Ruby -------------------------------------------------------------

    /// The value of `name:` or `name =>` among the arguments.
    fn ruby_option<'t>(&self, call: &Call<'t>, name: &str, source: &[u8]) -> Option<Node<'t>> {
        call.args.iter().find_map(|arg| {
            let key = arg
                .child_by_field_name("key")
                .filter(|_| arg.kind() == "pair")?;
            let is_named = self.node_text(key, source).trim_matches(':') == name;
            arg.child_by_field_name("value").filter(|_| is_named)
        })
    }

    /// What `namespace`, `scope` and `resources` put around their block.
    fn rails_place(&self, call: &Call, source: &[u8], place: &Place) -> Option<Rc<Place>> {
        let first = call.args.first().and_then(|arg| self.literal(*arg, source));
        let mut inside = place.clone();
        match (call.word, first) {
            ("draw", _) => inside.is_rails = true,
            _ if !place.is_rails => return None,
            ("namespace" | "scope", path) => {
                inside.prefix = join(&place.prefix, path.unwrap_or_default());
                let module = match call.word {
                    "namespace" => path,
                    _ => self
                        .ruby_option(call, "module", source)
                        .and_then(|module| self.literal(module, source)),
                };
                if let Some(module) = module {
                    inside.module.push_str(&camel_case(module));
                    inside.module.push_str("::");
                }
            }
            ("resources" | "resource", Some(name)) => {
                let resource = self.rails_resource(call, name, source, place);
                inside.prefix = resource.around.clone();
                inside.controller = Some(resource.controller.clone());
                inside.module = resource.module.clone();
                inside.resource = Some(resource);
            }
            // What `concern :commentable do … end` holds is routed elsewhere.
            ("concern", _) => inside.is_handler = true,
            // `member do get :preview end` is `/articles/:id/preview`.
            ("member", None) => inside.prefix = place.resource.as_ref()?.one.clone(),
            ("collection", None) => inside.prefix = place.resource.as_ref()?.all.clone(),
            _ => return None,
        }
        Some(Rc::new(inside))
    }

    /// Ruby on Rails in `routes.draw do … end`, Sinatra elsewhere.
    /// What `resources :name` or `resource :name` in `place` stands for.
    fn rails_resource(&self, call: &Call, name: &str, source: &[u8], place: &Place) -> Resource {
        let option = |name| {
            let value = self.ruby_option(call, name, source)?;
            self.literal(value, source)
        };
        let all = join(&place.prefix, option("path").unwrap_or(name));
        let is_single = call.word == "resource";
        let param = option("param").unwrap_or("id");
        let one = |param: String| match is_single {
            true => all.clone(),
            false => join(&all, &format!(":{param}")),
        };
        let controller = match option("controller") {
            Some(controller) => controller.to_string(),
            None if is_single => format!("{name}s"),
            None => name.to_string(),
        };
        let mut module = place.module.clone();
        if let Some(own) = option("module") {
            module.push_str(&camel_case(own));
            module.push_str("::");
        }
        Resource {
            one: one(param.to_string()),
            around: one(format!("{}_{param}", singular(name))),
            controller,
            module,
            all,
        }
    }

    fn ruby_routes(&self, call: &Call, line: u32, source: &[u8], place: &Place) -> Vec<Registered> {
        if call.receiver.is_some() {
            return Vec::new();
        }
        let first = call.args.first().copied();
        let path = first.and_then(|arg| self.literal(arg, source));
        if !place.is_rails {
            let has_block = call
                .args
                .last()
                .is_some_and(|arg| arg.kind().contains("block"));
            let (Some(method), Some(path)) = (method_of(call.word), path) else {
                return Vec::new();
            };
            if !has_block || !path.starts_with('/') {
                return Vec::new();
            }
            let name = route_name(method, path);
            let found = Registered::by_arguments(name, How::Route, &call.args[1..], line);
            return found.into_iter().collect();
        }
        let route = |method: &str, path: String, handler: CallReference| Registered {
            name: route_name(method, &path),
            how: How::Route,
            lines: (line, line),
            handlers: vec![Handler::Named(handler)],
        };
        // `articles#index` or, below `resources :articles`, `index`
        let action = |node: Node, target: &str| {
            let (controller, action) = match target.split_once('#') {
                Some((controller, action)) => (controller.to_string(), action),
                None => (place.controller.clone()?, target),
            };
            let class = controller_class(&place.module, &controller);
            Some(self.named_at(node, action, Some(&class)))
        };
        match (call.word, first) {
            ("resources" | "resource", Some(_)) => {
                let listed = |name: &str| {
                    let node = self.ruby_option(call, name, source)?;
                    Some(self.node_text(node, source).to_string())
                };
                let has = |list: &str, action: &str| {
                    list.split(|c: char| !c.is_alphanumeric())
                        .any(|word| word == action)
                };
                let (only, except) = (listed("only"), listed("except"));
                let names = call.args.iter().filter(|arg| arg.kind() == "simple_symbol");
                let routes = |node: &Node| {
                    let name = self.literal(*node, source)?;
                    let resource = self.rails_resource(call, name, source, place);
                    let class = controller_class(&resource.module, &resource.controller);
                    let is_single = call.word == "resource";
                    let actions = RESOURCE_ACTIONS.iter().filter(|(action, ..)| {
                        !(is_single && *action == "index")
                            && only.as_ref().is_none_or(|only| has(only, action))
                            && !except.as_ref().is_some_and(|except| has(except, action))
                    });
                    let routes = actions.map(|(action, method, is_one, rest)| {
                        let path = if *is_one {
                            &resource.one
                        } else {
                            &resource.all
                        };
                        let handler = self.named_at(*node, action, Some(&class));
                        route(method, join(path, rest), handler)
                    });
                    Some(routes.collect::<Vec<_>>())
                };
                names.filter_map(routes).flatten().collect()
            }
            ("root", Some(node)) => {
                let node = self.ruby_option(call, "to", source).unwrap_or(node);
                let target = self
                    .literal(node, source)
                    .and_then(|target| action(node, target));
                target
                    .map(|target| route("GET", place.prefix.clone(), target))
                    .into_iter()
                    .collect()
            }
            (word, Some(node)) => {
                let method = if word == "match" {
                    Some("ANY")
                } else {
                    method_of(word)
                };
                let Some(method) = method else {
                    return Vec::new();
                };
                // `get "/login" => "login#index"`
                let pair = (node.kind() == "pair").then(|| {
                    let field = |name| node.child_by_field_name(name);
                    Some((self.literal(field("key")?, source)?, field("value")?))
                });
                let (path, target) = match pair.flatten() {
                    Some((path, target)) => (path, Some(target)),
                    None => match path {
                        Some(path) => (path, self.ruby_option(call, "to", source)),
                        None => return Vec::new(),
                    },
                };
                let named = match target {
                    Some(node) => self.literal(node, source).and_then(|to| action(node, to)),
                    // `get :feed`, or `get "articles/feed"`
                    None => match path.trim_start_matches('/').split_once('/') {
                        Some((controller, name)) if !name.contains('/') => {
                            let class = controller_class(&place.module, controller);
                            Some(self.named_at(node, name, Some(&class)))
                        }
                        Some(_) => None,
                        None => action(node, path),
                    },
                };
                // `get :preview, on: :member`
                let on = self
                    .ruby_option(call, "on", source)
                    .and_then(|on| self.literal(on, source));
                let prefix = match (on, &place.resource) {
                    (Some("member"), Some(resource)) => &resource.one,
                    (Some("collection"), Some(resource)) => &resource.all,
                    _ => &place.prefix,
                };
                named
                    .map(|named| route(method, join(prefix, path), named))
                    .into_iter()
                    .collect()
            }
            _ => Vec::new(),
        }
    }
}

/// `Api::ArticlesController` of `articles` in the module `Api::`.
fn controller_class(module: &str, controller: &str) -> String {
    format!("{module}{}Controller", camel_case(controller))
}

/// `story` of `stories`, as Rails names one of them in a path.
fn singular(name: &str) -> String {
    let strip = |end| name.strip_suffix(end);
    if let Some(stem) = strip("ies") {
        return format!("{stem}y");
    }
    let has_long_end = ["sses", "xes", "ches", "shes", "uses"]
        .iter()
        .any(|end| name.ends_with(end));
    match strip("es").filter(|_| has_long_end).or_else(|| strip("s")) {
        Some(stem) if !name.ends_with("ss") => stem.to_string(),
        _ => name.to_string(),
    }
}

/// `Admin::UserSettings` of `admin/user_settings`.
fn camel_case(name: &str) -> String {
    let mut class = String::new();
    for (index, part) in name.split('/').enumerate() {
        if index > 0 {
            class.push_str("::");
        }
        for word in part.split('_') {
            let mut letters = word.chars();
            class.extend(letters.next().map(|first| first.to_ascii_uppercase()));
            class.push_str(letters.as_str());
        }
    }
    class
}

/// Whether `word` makes a server or a router: `express`, `new Hono`.
fn makes_server(word: &str) -> bool {
    const MAKERS: &[&str] = &[
        "Elysia",
        "Fastify",
        "Hono",
        "Koa",
        "OpenAPIHono",
        "createServer",
        "express",
        "fastify",
        "polka",
        "restify",
    ];
    MAKERS.contains(&word) || word.ends_with("Router")
}

/// Whether `node` is a function: what it assigns is known inside it only.
fn is_function(node: Node) -> bool {
    let kind = node.kind();
    let is_named = ["function", "method", "closure", "lambda", "func_literal"]
        .iter()
        .any(|part| kind.contains(part));
    is_named && !kind.contains("call") && !kind.contains("invocation")
}

/// Whether a variable of this name is a server or its router.
fn names_server(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "app", "router", "server", "routes", "route", "fastify", "javalin",
    ]
    .iter()
    .any(|end| name.ends_with(end))
}
