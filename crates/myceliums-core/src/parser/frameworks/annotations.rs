//! Routes and listeners registered by an annotation of the handler:
//! `@GetMapping("/users/{id}")`, `@app.route("/users")`, `[HttpGet("{id}")]`,
//! `#[get("/users")]`, `@OnEvent("user.created")`.

use super::routes::Groups;
use super::{events, join, method_of, route_name, Handler, Registered};
use crate::leads_to::How;
use crate::parser::{ParsedSymbol, SourceLanguage, SourceParser};
use myceliums_storage::SymbolKind;
use std::collections::HashMap;

/// An annotation, decorator or attribute of a definition.
struct Annotation<'a> {
    /// `GetMapping`, `app.route`
    name: &'a str,
    /// What is between its parentheses.
    args: &'a str,
    /// The line it is in.
    line: u32,
}

impl Annotation<'_> {
    /// The name without what stands before it: `route` of `app.route`.
    fn word(&self) -> &str {
        self.name.rsplit(['.', ':']).next().unwrap_or(self.name)
    }

    /// The arguments with their names, if they have one.
    fn arguments(&self) -> Vec<(Option<&str>, &str)> {
        let named = |argument: &'_ str| {
            let text = argument.trim();
            let split = text.find(['=', ':'])?;
            let name = text[..split].trim();
            let is_name = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
            is_name.then_some((split, name.len()))
        };
        let args = self.args.trim();
        // `@Controller({ path: "users" })`
        let object = args
            .strip_prefix('{')
            .and_then(|args| args.strip_suffix('}'));
        let args = object.filter(|object| object.contains(':')).unwrap_or(args);
        split_outside(args, ',')
            .into_iter()
            .filter(|argument| !argument.trim().is_empty())
            .map(|argument| match named(argument) {
                Some((split, length)) => {
                    let text = argument.trim_start();
                    (Some(&text[..length]), text[split + 1..].trim())
                }
                None => (None, argument.trim()),
            })
            .collect()
    }
}

impl SourceParser {
    /// Adds what the annotations of `symbols` register.
    pub(super) fn registered_by_annotations(
        &self,
        symbols: &[ParsedSymbol],
        lines: &[&str],
        groups: &Groups,
        found: &mut Vec<Registered>,
    ) {
        let is_known = matches!(
            self.lang,
            SourceLanguage::TypeScript
                | SourceLanguage::Tsx
                | SourceLanguage::JavaScript
                | SourceLanguage::Python
                | SourceLanguage::Java
                | SourceLanguage::Kotlin
                | SourceLanguage::CSharp
                | SourceLanguage::Rust
                | SourceLanguage::Php
        );
        if !is_known {
            return;
        }
        let mut classes: HashMap<&str, Vec<&ParsedSymbol>> = HashMap::new();
        for class in symbols {
            if matches!(class.kind, SymbolKind::Class | SymbolKind::Interface) {
                classes.entry(&class.name).or_default().push(class);
            }
        }
        for symbol in symbols {
            if !matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method) {
                continue;
            }
            let annotations = self.annotations_of(symbol, lines);
            if annotations.is_empty() {
                continue;
            }
            let handler = || Handler::Defined(symbol.name.clone(), symbol.start_line);
            for annotation in &annotations {
                if let Some(event) = self.event_of_annotation(annotation, symbol) {
                    found.push(Registered {
                        name: event,
                        how: How::Event,
                        lines: (annotation.line, annotation.line),
                        handlers: vec![handler()],
                    });
                }
            }
            let parent = symbol.parent_name.as_deref().unwrap_or_default();
            let parent = parent.rsplit(['.', ':', '\\']).next().unwrap_or_default();
            let class = classes.get(parent).into_iter().flatten().filter(|class| {
                class.start_line <= symbol.start_line && symbol.end_line <= class.end_line
            });
            let class = class.max_by_key(|class| class.start_line).copied();
            for (name, line) in self.annotated_routes(symbol, class, &annotations, lines, groups) {
                found.push(Registered {
                    name,
                    how: How::Route,
                    lines: (line, line),
                    handlers: vec![handler()],
                });
            }
        }
    }

    /// The names and lines of the routes that lead to `symbol`.
    fn annotated_routes(
        &self,
        symbol: &ParsedSymbol,
        class: Option<&ParsedSymbol>,
        annotations: &[Annotation],
        lines: &[&str],
        groups: &Groups,
    ) -> Vec<(String, u32)> {
        // The paths and the methods of the annotation `a` of a method.
        let read = |a: &Annotation| -> Option<(Vec<String>, Vec<&'static str>)> {
            let paths = self.paths_of(a);
            let word = a.word();
            let methods = || {
                let arguments = a.arguments();
                let named = arguments
                    .iter()
                    .filter(|(name, _)| matches!(*name, Some("method" | "methods")));
                let mut found: Vec<&'static str> = Vec::new();
                for (_, value) in named {
                    // `RequestMethod.GET`, `["GET", "POST"]`
                    let words = value.split(|c: char| !c.is_ascii_alphabetic());
                    found.extend(words.filter_map(method_of));
                }
                found
            };
            match self.lang {
                SourceLanguage::Python => {
                    let (receiver, _) = a.name.rsplit_once('.')?;
                    let prefix = groups.get(receiver, a.line).unwrap_or_default();
                    let path = paths.into_iter().next()?;
                    if !path.starts_with('/') && !(path.is_empty() && word != "patch") {
                        return None;
                    }
                    let given = methods();
                    let methods = match (word, method_of(word)) {
                        (_, Some(method)) => vec![method],
                        ("websocket", _) => vec!["WS"],
                        ("route" | "api_route", _) if given.is_empty() => vec!["GET"],
                        ("route" | "api_route", _) => given,
                        _ => return None,
                    };
                    Some((vec![join(prefix, &path)], methods))
                }
                SourceLanguage::Rust => {
                    let is_path = |path: &String| path.starts_with('/');
                    let path = paths.into_iter().next().filter(is_path)?;
                    let method = method_of(word)?;
                    Some((vec![path], vec![method]))
                }
                SourceLanguage::Php => (word == "Route").then(|| (paths, methods())),
                SourceLanguage::CSharp => {
                    let method = word.strip_prefix("Http").and_then(method_of)?;
                    Some((paths, vec![method]))
                }
                // Spring, JAX-RS, Micronaut, NestJS.
                _ => match word.strip_suffix("Mapping") {
                    Some("Request") => Some((paths, methods())),
                    Some(word) => method_of(word).map(|method| (paths, vec![method])),
                    // JAX-RS has the path beside it, `@GET @Path("/users")`; with
                    // a path it is Retrofit's `@GET("users")`, a client.
                    None => method_of(word)
                        .filter(|method| *method != word || paths.is_empty())
                        .map(|method| (paths, vec![method])),
                },
            }
        };
        let of_class = class.map_or(Vec::new(), |class| self.annotations_of(class, lines));
        let base = match (self.lang, class) {
            (SourceLanguage::Python | SourceLanguage::Rust, _) => vec![String::new()],
            _ => match self.base_of_class(&of_class) {
                Some(base) => base,
                None => return Vec::new(),
            },
        };
        let mut routes = Vec::new();
        for annotation in annotations {
            let Some((mut paths, mut methods)) = read(annotation) else {
                continue;
            };
            if paths.is_empty() {
                // `@GET @Path("/{id}")`, `[HttpGet] [Route("{id}")]`
                let beside = annotations
                    .iter()
                    .filter(|a| matches!(a.word(), "Path" | "Route"));
                paths = beside.flat_map(|a| self.paths_of(a)).collect();
            }
            if paths.is_empty() {
                paths.push(String::new());
            }
            if methods.is_empty() {
                methods.push("ANY");
            }
            for method in &methods {
                for (path, base) in paths.iter().flat_map(|p| base.iter().map(move |b| (p, b))) {
                    let path = match (self.lang, path.strip_prefix('~')) {
                        (SourceLanguage::CSharp, Some(path)) => path.to_string(),
                        (SourceLanguage::CSharp, None) if path.starts_with('/') => path.clone(),
                        _ => join(&join("", base), path),
                    };
                    let class = class.map_or("", |class| class.name.as_str());
                    let controller = class.strip_suffix("Controller").unwrap_or(class);
                    let path = path
                        .replace("[controller]", &controller.to_lowercase())
                        .replace("[action]", &symbol.name.to_lowercase());
                    routes.push((route_name(method, &path), annotation.line));
                }
            }
        }
        routes
    }

    /// The paths that the annotations of a class put before those of its
    /// methods; `None` when the class handles no requests.
    fn base_of_class(&self, annotations: &[Annotation]) -> Option<Vec<String>> {
        let is_client = |a: &Annotation| {
            const CLIENTS: [&str; 4] = [
                "Client",
                "FeignClient",
                "HttpExchange",
                "RegisterRestClient",
            ];
            CLIENTS.contains(&a.word())
        };
        if annotations.iter().any(is_client) {
            return None;
        }
        let is_ts = matches!(
            self.lang,
            SourceLanguage::TypeScript | SourceLanguage::Tsx | SourceLanguage::JavaScript
        );
        let mut is_controller = !is_ts;
        for annotation in annotations {
            let word = annotation.word();
            is_controller |= word.ends_with("Controller") || word == "Route";
            let holds_path = match word {
                "RequestMapping" | "Path" | "Route" | "RoutePrefix" => true,
                _ => word.ends_with("Controller"),
            };
            let mut paths = self.paths_of(annotation);
            // Spring's `@Controller("name")` names the object.
            let is_jvm = matches!(self.lang, SourceLanguage::Java | SourceLanguage::Kotlin);
            if is_jvm && word.ends_with("Controller") {
                paths.retain(|path| path.starts_with('/'));
            }
            if holds_path && !paths.is_empty() {
                return Some(paths);
            }
        }
        is_controller.then(|| vec![String::new()])
    }

    /// The paths that an annotation has: its first argument, or the one
    /// called `value` or `path`.
    fn paths_of(&self, annotation: &Annotation) -> Vec<String> {
        let arguments = annotation.arguments();
        let held = arguments
            .iter()
            .enumerate()
            .find(|(index, (name, _))| match name {
                None => *index == 0,
                Some(name) => matches!(*name, "value" | "path" | "template"),
            });
        let Some((_, (_, value))) = held else {
            return Vec::new();
        };
        // `{"/a", "/b"}`, `["/a", "/b"]`
        let list = value
            .strip_prefix(['{', '['])
            .and_then(|v| v.strip_suffix(['}', ']']));
        let list = list.or_else(|| value.strip_prefix("arrayOf(")?.strip_suffix(')'));
        split_outside(list.unwrap_or(value), ',')
            .into_iter()
            .filter_map(|text| self.literal_text(text))
            .map(str::to_string)
            .collect()
    }

    /// The event that the annotation makes `symbol` a listener of.
    fn event_of_annotation(&self, a: &Annotation, symbol: &ParsedSymbol) -> Option<String> {
        match a.word() {
            // NestJS
            "OnEvent" | "EventPattern" | "MessagePattern" => self.paths_of(a).into_iter().next(),
            // Python: `@emitter.on("user.created")`
            "on" if self.lang == SourceLanguage::Python => {
                let event = self.paths_of(a).into_iter().next()?;
                events::is_telling(&event).then_some(event)
            }
            // Spring, Guava: by the class of the event.
            "EventListener" | "TransactionalEventListener" | "Subscribe" => {
                let (_, params) = symbol.signature.split_once(&format!("{}(", symbol.name))?;
                let first = params.split([',', ')']).next()?;
                let first = first.trim().trim_start_matches("final ");
                let class = match self.lang {
                    SourceLanguage::Kotlin => first.split_once(':')?.1.trim(),
                    _ => first.split_whitespace().next()?,
                };
                let class = class.split('<').next()?.rsplit('.').next()?;
                class
                    .starts_with(char::is_uppercase)
                    .then(|| class.to_string())
            }
            _ => None,
        }
    }

    /// The annotations of a definition.
    fn annotations_of<'a>(&self, symbol: &'a ParsedSymbol, lines: &[&str]) -> Vec<Annotation<'a>> {
        let has_metadata = matches!(
            self.lang,
            SourceLanguage::TypeScript
                | SourceLanguage::Tsx
                | SourceLanguage::JavaScript
                | SourceLanguage::Python
                | SourceLanguage::Rust
        );
        if !has_metadata {
            return head_annotations(&symbol.content, symbol.start_line);
        }
        let decorators = symbol
            .metadata
            .iter()
            .flat_map(|metadata| &metadata.decorators);
        decorators
            .filter_map(|text| {
                let first = text.lines().next()?.trim();
                // It stands in the line of the definition or before it.
                let end = (symbol.end_line as usize).min(lines.len());
                let start = (symbol.start_line as usize).min(end);
                let above = lines[..start].iter().rposition(|line| line.contains(first));
                let line = above.or_else(|| {
                    let below = lines[start..end]
                        .iter()
                        .position(|line| line.contains(first));
                    below.map(|line| line + start)
                });
                annotation(text, line? as u32 + 1)
            })
            .collect()
    }
}

/// Reads `@Name(args)`, `#[name(args)]` or `Name(args)`.
fn annotation(text: &str, line: u32) -> Option<Annotation<'_>> {
    let text = text.trim();
    let text = text
        .strip_prefix("#[")
        .and_then(|t| t.strip_suffix(']'))
        .unwrap_or(text);
    let text = text.trim_start_matches('@').trim();
    let (name, args) = match text.split_once('(') {
        Some((name, args)) => (name, args.trim_end().strip_suffix(')')?),
        None => (text, ""),
    };
    let name = name.trim();
    (!name.is_empty()).then_some(Annotation { name, args, line })
}

/// The annotations that `content`, the source of a definition from `line` on,
/// starts with (Java, Kotlin, C#, PHP).
fn head_annotations(content: &str, line: u32) -> Vec<Annotation<'_>> {
    let mut found = Vec::new();
    let mut rest = content;
    loop {
        rest = rest.trim_start();
        let at = line + content[..content.len() - rest.len()].matches('\n').count() as u32;
        if rest.starts_with("//") {
            rest = rest.split_once('\n').map_or("", |(_, after)| after);
        } else if rest.starts_with("/*") {
            rest = rest.split_once("*/").map_or("", |(_, after)| after);
        } else if rest.starts_with("#[") || rest.starts_with('[') {
            let open = if rest.starts_with('#') { 1 } else { 0 };
            let Some(length) = balanced(&rest[open..]) else {
                return found;
            };
            // `[Authorize, HttpGet("{id}")]`
            let list = &rest[open + 1..open + length - 1];
            found.extend(
                split_outside(list, ',')
                    .into_iter()
                    .filter_map(|a| annotation(a, at)),
            );
            rest = &rest[open + length..];
        } else if rest.starts_with('@') {
            let is_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '@' | ':');
            let mut end = rest.find(|c: char| !is_name(c)).unwrap_or(rest.len());
            if rest[end..].starts_with('(') {
                let Some(length) = balanced(&rest[end..]) else {
                    return found;
                };
                end += length;
            }
            found.extend(annotation(&rest[..end], at));
            rest = &rest[end..];
        } else {
            return found;
        }
    }
}

/// The length of the bracket that `text` starts with, up to its end.
fn balanced(text: &str) -> Option<usize> {
    let mut depth = 0_u32;
    for (at, c) in outside_strings(text) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// `text` cut at every `separator` that is in no bracket and no string.
fn split_outside(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0_i32, 0);
    for (at, c) in outside_strings(text) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            c if c == separator && depth == 0 => {
                parts.push(&text[start..at]);
                start = at + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// The characters of `text` that are in no string literal.
fn outside_strings(text: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    let (mut quote, mut is_escaped) = (None, false);
    text.char_indices().filter(move |&(_, c)| {
        let was_escaped = std::mem::take(&mut is_escaped);
        match quote {
            Some(open) => {
                is_escaped = c == '\\' && !was_escaped;
                if c == open && !was_escaped {
                    quote = None;
                }
                false
            }
            None if matches!(c, '"' | '\'' | '`') => {
                quote = Some(c);
                false
            }
            None => true,
        }
    })
}
