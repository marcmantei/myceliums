//! Routes that the place of a file registers: `app/api/users/route.ts` of
//! Next.js, `src/routes/api/users/+server.ts` of SvelteKit.

use super::{join, method_of, route_name};
use crate::leads_to::How;
use crate::parser::classify::is_test_path;
#[cfg(doc)]
use crate::parser::to_code_symbols;
use crate::parser::{CallReference, NamePosition, NameUse, ParseResult, ParsedSymbol};
use myceliums_storage::SymbolKind;

/// Whether the file at `path` is a test: a server in one stands for another.
/// `test` and `spec` count here at any depth, `plugins/chat/test/…`.
fn is_test(path: &str) -> bool {
    let mut parts = path.split(['/', '\\']).rev();
    let stem = parts.next().and_then(|name| name.split('.').next());
    is_test_path(path)
        || stem.is_some_and(|stem| stem.ends_with("-test"))
        || parts.any(|dir| matches!(dir, "test" | "tests" | "spec"))
}

/// The parse result of the file at `path` with the routes of that place: the
/// step between parsing a file and [`to_code_symbols`] wherever its symbols
/// are compared with those of an index. A
/// test registers routes to try them, so those of test files are left out.
pub fn with_routes_of(path: &str, mut parsed: ParseResult) -> ParseResult {
    if is_test(path) {
        parsed
            .symbols
            .retain(|symbol| symbol.kind != SymbolKind::Route);
        parsed.name_uses.retain(|used| used.how != How::Route);
        return parsed;
    }
    let Some(place) = place_of(path) else {
        return parsed;
    };
    let functions = parsed.symbols.iter().filter(|symbol| {
        let is_code = matches!(
            symbol.kind,
            SymbolKind::Function | SymbolKind::Constant | SymbolKind::Variable
        );
        is_code && symbol.parent_name.is_none()
    });
    let functions: Vec<&ParsedSymbol> = functions.collect();
    let mut routes = Vec::new();
    for &symbol in &functions {
        let method = method_of(&symbol.name).filter(|method| *method == symbol.name);
        let method = match place.has_methods {
            true => method,
            // The function that a file below `pages/api` exports.
            false => (symbol.name == "handler" || functions.len() == 1).then_some("ANY"),
        };
        let Some(method) = method else {
            continue;
        };
        routes.push(ParsedSymbol {
            name: route_name(method, &place.route),
            kind: SymbolKind::Route,
            end_line: symbol.start_line,
            signature: symbol.signature.clone(),
            content: symbol.signature.clone(),
            metadata: None,
            ..symbol.clone()
        });
        parsed.name_uses.push(NameUse {
            name: CallReference {
                caller_name: route_name(method, &place.route),
                callee_name: symbol.name.clone(),
                line: symbol.start_line,
                name_at: Some(NamePosition {
                    line: symbol.start_line,
                    column: 0,
                }),
                ..CallReference::default()
            },
            how: How::Route,
        });
    }
    parsed.symbols.extend(routes);
    parsed
}

/// The route of a file by its place.
struct FilePlace {
    route: String,
    /// The functions `GET`, `POST`, … answer the methods of their names.
    has_methods: bool,
}

fn place_of(path: &str) -> Option<FilePlace> {
    let (dir, file) = path.rsplit_once('/')?;
    let (name, extension) = file.rsplit_once('.')?;
    if !matches!(extension, "ts" | "js" | "tsx" | "jsx" | "mts" | "mjs") {
        return None;
    }
    // What comes after the last directory `root` of the path.
    let below = |path: &str, root: &str| -> Option<String> {
        let parts: Vec<&str> = path.split('/').collect();
        let at = parts.iter().rposition(|part| *part == root)?;
        // `(group)` and `@slot` are no part of the address.
        let parts = parts[at + 1..]
            .iter()
            .filter(|part| !part.starts_with(['(', '@']));
        Some(parts.fold(String::new(), |route, part| join(&route, part)))
    };
    let (route, has_methods) = match name {
        "route" => (below(dir, "app")?, true),
        "+server" => (below(dir, "routes")?, true),
        _ => {
            let route = below(&format!("{dir}/{name}"), "pages")?;
            let route = route.strip_suffix("/index").unwrap_or(&route).to_string();
            route.starts_with("/api").then_some((route, false))?
        }
    };
    Some(FilePlace { route, has_methods })
}
