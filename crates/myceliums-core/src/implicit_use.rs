//! Functions that a language uses although nothing in the code calls them:
//! constructors, entry points, and declarations of what is defined elsewhere.
//!
//! Every rule belongs to a language. In Python, `main` is a function like any
//! other: if nothing calls it, nothing runs it.

use crate::resolver::language_family;
use myceliums_storage::{CodeSymbol, SymbolKind};

/// The methods PHP calls by itself. The case of a name does not matter there.
const PHP_MAGIC_METHODS: [&str; 17] = [
    "__construct",
    "__destruct",
    "__call",
    "__callStatic",
    "__get",
    "__set",
    "__isset",
    "__unset",
    "__sleep",
    "__wakeup",
    "__serialize",
    "__unserialize",
    "__toString",
    "__invoke",
    "__set_state",
    "__clone",
    "__debugInfo",
];

/// The methods Ruby calls by itself: those that set an object up, the answers
/// to an unknown name, and what a class or module learns about its use.
const RUBY_HOOKS: [&str; 12] = [
    "initialize",
    "initialize_copy",
    "initialize_clone",
    "initialize_dup",
    "method_missing",
    "respond_to_missing?",
    "const_missing",
    "inherited",
    "included",
    "extended",
    "prepended",
    "method_added",
];

/// Whether the language of `symbol`, a function or method, calls it by itself
/// or only reads it as a declaration.
pub(crate) fn is_used_by_its_language(symbol: &CodeSymbol) -> bool {
    let name = symbol.name.as_str();
    let is_method = symbol.kind == SymbolKind::Method;
    match language_family(&symbol.file_path) {
        Some("python") => is_dunder(name),
        Some("js") => is_method && name == "constructor",
        Some("php") => {
            is_method && (PHP_MAGIC_METHODS.iter()).any(|magic| magic.eq_ignore_ascii_case(name))
        }
        Some("rb") => RUBY_HOOKS.contains(&name),
        Some("csharp") => name == "Main" || is_constructor(symbol),
        // Scala names its further constructors `this`.
        Some("jvm") => matches!(name, "main" | "this") || is_constructor(symbol),
        Some("c") => {
            let is_entry = !is_method && name == "main";
            is_entry || is_constructor(symbol) || is_only_declared(symbol)
        }
        Some("go") => !is_method && matches!(name, "main" | "init"),
        Some("rs" | "dart" | "zig") => !is_method && name == "main",
        // `static func main()` of the type marked with `@main`.
        Some("swift") => is_method && name == "main",
        _ => false,
    }
}

/// `__enter__`: Python calls it for a statement, an operator or a function.
fn is_dunder(name: &str) -> bool {
    name.len() > 4 && name.starts_with("__") && name.ends_with("__")
}

/// Whether `symbol` has the name of its type, as a constructor, or is a
/// destructor (`~Box`). In C++, what is defined outside of the type names it
/// only in the signature: `Box<T>::Box()`.
fn is_constructor(symbol: &CodeSymbol) -> bool {
    let name = symbol.name.as_str();
    let type_name = symbol.qualified_name.rsplit('.').nth(1);
    let outside = symbol.signature.split_once(&format!("::{name}"));
    let names_its_type = |(owner, _): (&str, &str)| {
        let mut words = owner.split(|c: char| !(c.is_alphanumeric() || c == '_'));
        words.any(|word| word == name)
    };
    name.starts_with('~') || type_name == Some(name) || outside.is_some_and(names_its_type)
}

/// A prototype: `int push(struct queue *q);`. The function itself is defined
/// elsewhere, where it has a body.
fn is_only_declared(symbol: &CodeSymbol) -> bool {
    !symbol.content.is_empty() && !symbol.content.contains('{')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the extractors read is tested with [`crate::unused`]. They read no
    /// functions from Zig files yet.
    #[test]
    fn a_zig_program_begins_with_main() {
        let main = CodeSymbol {
            uid: "main".to_string(),
            name: "main".to_string(),
            qualified_name: "main".to_string(),
            kind: SymbolKind::Function,
            file_path: "src/main.zig".to_string(),
            start_line: 1,
            end_line: 1,
            signature: "pub fn main() void".to_string(),
            content: "pub fn main() void {}".to_string(),
            repo_id: "test".to_string(),
            metadata: None,
        };
        assert!(is_used_by_its_language(&main));
        let method = CodeSymbol {
            kind: SymbolKind::Method,
            ..main
        };
        assert!(!is_used_by_its_language(&method));
    }
}
