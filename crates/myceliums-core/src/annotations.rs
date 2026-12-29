//! What stands in front of a function and may hand it on to something that
//! calls it: decorators, attributes, annotations.

use crate::resolver::language_family;
use myceliums_storage::{CodeSymbol, SymbolMetadata};

/// The decorators, attributes or annotations of `symbol`, as they are written.
/// The index records them for Python, TypeScript, JavaScript, Rust and Dart. In
/// the other languages, the signature contains them.
pub(crate) fn annotations_of(symbol: &CodeSymbol) -> Vec<String> {
    let recorded = metadata_of(symbol).decorators;
    if !recorded.is_empty() {
        return recorded;
    }
    let openings: &[&str] = match language_family(&symbol.file_path) {
        Some("jvm" | "swift") => &["@"],
        Some("csharp") => &["["],
        Some("php") => &["#["],
        Some("c") => &["[[", "__attribute__", "__declspec"],
        _ => &[],
    };
    written_in(&symbol.signature, openings)
}

/// What the index records about `symbol` besides its text.
pub(crate) fn metadata_of(symbol: &CodeSymbol) -> SymbolMetadata {
    let json = symbol.metadata.as_deref();
    json.and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default()
}

/// The annotations before or among the modifiers in `signature`. Each begins
/// with one of `openings`. Those of the parameters are not the function's.
fn written_in(signature: &str, openings: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = signature.trim_start();
    while !rest.is_empty() && !rest.starts_with('(') {
        let length = if openings.iter().any(|opening| rest.starts_with(opening)) {
            let length = annotation_length(rest);
            // `[]` belongs to the type of an array.
            if rest[..length].contains(char::is_alphabetic) {
                found.push(rest[..length].to_string());
            }
            length
        } else {
            let word_ends = |c: char| c.is_whitespace() || c == '(';
            rest.find(word_ends).unwrap_or(rest.len())
        };
        rest = rest[length..].trim_start();
    }
    found
}

/// The length of the annotation that `text` begins with: a name, if it has one
/// before its brackets, and the brackets.
fn annotation_length(text: &str) -> usize {
    let name_ends = |c: char| c.is_whitespace() || matches!(c, '(' | '[');
    let name = text.find(name_ends).unwrap_or(text.len());
    if text[name..].starts_with(['(', '[']) {
        name + bracketed_length(&text[name..])
    } else {
        name
    }
}

/// The length of the bracket that `text` begins with and what it contains. A
/// bracket in a string literal closes nothing. A signature can end within an
/// annotation, because in some languages it ends at the first brace.
fn bracketed_length(text: &str) -> usize {
    let mut depth = 0;
    let mut quote = None;
    let mut characters = text.char_indices();
    while let Some((at, c)) = characters.next() {
        match (quote, c) {
            (Some(_), '\\') => {
                characters.next();
            }
            (Some(open), _) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            (None, _) => {}
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::written_in;

    #[test]
    fn annotations_stand_before_or_among_the_modifiers() {
        let of = |openings: &[&str], signature: &str| written_in(signature, openings);
        assert_eq!(
            of(
                &["@"],
                "@Scheduled(cron = \"0 0 ) \\\" *\")\n    @Lazy private @Nullable String sweep(@Value(\"a\") int b)"
            ),
            [
                "@Scheduled(cron = \"0 0 ) \\\" *\")",
                "@Lazy",
                "@Nullable"
            ]
        );
        assert_eq!(
            of(
                &["["],
                "[Fact, Trait(\"a\", \"]\")]\n[Slow]\npublic int [] Checks([In] int a)"
            ),
            ["[Fact, Trait(\"a\", \"]\")]", "[Slow]"]
        );
        assert_eq!(
            of(
                &["#["],
                "#[Route('/x', methods: ['GET'])]\npublic function index()"
            ),
            ["#[Route('/x', methods: ['GET'])]"]
        );
        assert_eq!(
            of(
                &["[[", "__attribute__"],
                "[[nodiscard]] static __attribute__((constructor)) int start(void)"
            ),
            ["[[nodiscard]]", "__attribute__((constructor))"]
        );
        assert!(of(&["@"], "public String plain(@Value(\"a\") int b)").is_empty());
    }

    #[test]
    fn a_signature_may_end_within_an_annotation() {
        let found = written_in("@Names(value =", &["@"]);
        assert_eq!(found, ["@Names(value ="]);
        assert_eq!(written_in("@Größe", &["@"]), ["@Größe"]);
        assert!(written_in("", &["@"]).is_empty());
    }
}
