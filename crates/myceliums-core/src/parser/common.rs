//! Language-agnostic helpers shared by every extractor: node text,
//! signatures, rationale comments, and child lookup.

use super::{NamePosition, ParsedRationale, RationalePrefix, SourceParser};
use tree_sitter::Node;

/// Where the last word of the called `name` starts in `node`, the expression
/// that names it: `get` of `store.get`, `make` of `ns::make<T>`, `save` of
/// `save!`. `None` when `node` does not name it.
pub(crate) fn name_position(node: Node, name: &str, source: &[u8]) -> Option<NamePosition> {
    let text = node.utf8_text(source).ok()?;
    let (start, word) = last_word(name)?;
    let offset = match text.strip_suffix(name) {
        Some(before) => before.len() + start,
        None => last_word(text).filter(|(_, last)| *last == word)?.0,
    };
    let start = node.start_byte() + offset;
    let is_newline = |byte: &u8| *byte == b'\n';
    let line_start = source[..start]
        .iter()
        .rposition(is_newline)
        .map_or(0, |at| at + 1);
    let lines_after = source[start..node.end_byte()]
        .iter()
        .filter(|byte| is_newline(byte))
        .count();
    Some(NamePosition {
        line: (node.end_position().row - lines_after) as u32 + 1,
        column: (start - line_start) as u32,
    })
}

/// The last word of `text` that is not in brackets, and where it starts:
/// `Inner` of `Outer<int>.Inner`, `make` of `ns::make<T>`.
fn last_word(text: &str) -> Option<(usize, &str)> {
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    let mut depth = 0_u32;
    let mut start = None;
    let mut in_word = false;
    for (at, c) in text.char_indices() {
        match c {
            '<' | '[' | '(' => depth += 1,
            '>' | ']' | ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        let was_in_word = std::mem::replace(&mut in_word, depth == 0 && is_word(c));
        if in_word && !was_in_word {
            start = Some(at);
        }
    }
    let rest = &text[start?..];
    let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
    Some((start?, &rest[..end]))
}

impl SourceParser {
    pub(super) fn node_text<'a>(&self, node: Node<'a>, source: &'a [u8]) -> &'a str {
        node.utf8_text(source).unwrap_or("")
    }

    pub(super) fn extract_signature(&self, node: Node, source: &[u8]) -> String {
        let start = node.start_byte();
        let text = &source[start..];
        if let Some(pos) = text.iter().position(|&b| b == b'{' || b == b':') {
            let sig = std::str::from_utf8(&text[..pos]).unwrap_or("");
            sig.trim().to_string()
        } else {
            let first_line = self.node_text(node, source);
            first_line.lines().next().unwrap_or("").trim().to_string()
        }
    }

    /// Known rationale prefixes to scan for in comments.
    const RATIONALE_PREFIXES: &[(&'static str, RationalePrefix)] = &[
        ("NOTE:", RationalePrefix::Note),
        ("HACK:", RationalePrefix::Hack),
        ("WHY:", RationalePrefix::Why),
        ("TODO:", RationalePrefix::Todo),
        ("FIXME:", RationalePrefix::Fixme),
        ("IMPORTANT:", RationalePrefix::Important),
    ];

    /// Walk the AST and extract rationale comments from all comment nodes.
    /// This is language-agnostic: tree-sitter marks comment nodes with kinds
    /// like "comment", "line_comment", "block_comment", etc.
    pub(super) fn extract_rationales(node: Node, source: &[u8]) -> Vec<ParsedRationale> {
        let mut rationales = Vec::new();
        Self::walk_for_rationales(node, source, &mut rationales);
        rationales
    }

    fn walk_for_rationales(node: Node, source: &[u8], out: &mut Vec<ParsedRationale>) {
        let kind = node.kind();
        if kind.contains("comment") {
            let text = node.utf8_text(source).unwrap_or("");
            // A comment node may span multiple lines; check each line.
            for (offset, line) in text.lines().enumerate() {
                // Strip comment delimiters: //, #, /*, *, --, etc.
                let stripped = Self::strip_comment_delimiters(line);
                let trimmed = stripped.trim();
                for (prefix_str, prefix_kind) in Self::RATIONALE_PREFIXES {
                    if let Some(rest) = trimmed.strip_prefix(prefix_str) {
                        out.push(ParsedRationale {
                            prefix: prefix_kind.clone(),
                            text: rest.trim().to_string(),
                            line: node.start_position().row as u32 + offset as u32 + 1,
                        });
                        break; // only match first prefix per line
                    }
                }
            }
        }

        let cursor = &mut node.walk();
        for child in node.children(cursor) {
            Self::walk_for_rationales(child, source, out);
        }
    }

    /// Strip common comment delimiters to get to the annotation content.
    fn strip_comment_delimiters(line: &str) -> &str {
        let s = line.trim_start();
        // Order matters: try longer prefixes first
        if let Some(rest) = s.strip_prefix("///") {
            return rest;
        }
        if let Some(rest) = s.strip_prefix("//") {
            return rest;
        }
        if let Some(rest) = s.strip_prefix("/**") {
            return rest;
        }
        if let Some(rest) = s.strip_prefix("/*") {
            return rest;
        }
        if let Some(rest) = s.strip_prefix("*/") {
            return rest;
        }
        if let Some(rest) = s.strip_prefix('*') {
            return rest;
        }
        if let Some(rest) = s.strip_prefix('#') {
            return rest;
        }
        if let Some(rest) = s.strip_prefix("--") {
            return rest;
        }
        if let Some(rest) = s.strip_prefix("{-") {
            return rest;
        }
        if let Some(rest) = s.strip_prefix("-}") {
            return rest;
        }
        s
    }

    /// Helper to find the first child with a given kind
    pub(super) fn find_child_by_kind<'a>(&self, node: Node<'a>, kind: &str) -> Option<Node<'a>> {
        let mut cursor = node.walk();
        let result = node.children(&mut cursor).find(|c| c.kind() == kind);
        result
    }
}

#[cfg(test)]
mod tests {
    use crate::parser::{RationalePrefix, SourceLanguage, SourceParser};

    #[test]
    fn test_extract_rationale_from_typescript() {
        let mut parser = SourceParser::new(SourceLanguage::TypeScript).unwrap();
        let result = parser
            .parse(
                r#"
// NOTE: This handles edge case with empty arrays
// HACK: Workaround for upstream bug #123
function process(items: string[]) { return items; }

// TODO: Refactor this to use generics
function transform(x: any) { return x; }
"#,
            )
            .unwrap();
        assert_eq!(result.rationales.len(), 3);
        assert_eq!(result.rationales[0].prefix, RationalePrefix::Note);
        assert!(result.rationales[0].text.contains("handles edge case"));
        assert_eq!(result.rationales[1].prefix, RationalePrefix::Hack);
        assert_eq!(result.rationales[2].prefix, RationalePrefix::Todo);
    }

    #[test]
    fn test_extract_rationale_from_rust() {
        let mut parser = SourceParser::new(SourceLanguage::Rust).unwrap();
        let result = parser
            .parse(
                r#"
// WHY: We use a BTreeMap here for deterministic ordering
// IMPORTANT: This must be called before any I/O
fn setup() {}

// FIXME: Handle the error case properly
fn risky() {}
"#,
            )
            .unwrap();
        assert_eq!(result.rationales.len(), 3);
        assert_eq!(result.rationales[0].prefix, RationalePrefix::Why);
        assert_eq!(result.rationales[1].prefix, RationalePrefix::Important);
        assert_eq!(result.rationales[2].prefix, RationalePrefix::Fixme);
    }

    #[test]
    fn test_extract_rationale_from_python() {
        let mut parser = SourceParser::new(SourceLanguage::Python).unwrap();
        let result = parser
            .parse(
                r#"
# NOTE: Python uses hash comments
# TODO: Add type hints
def greet(name):
    return f"Hello {name}"
"#,
            )
            .unwrap();
        assert_eq!(result.rationales.len(), 2);
        assert_eq!(result.rationales[0].prefix, RationalePrefix::Note);
        assert_eq!(result.rationales[1].prefix, RationalePrefix::Todo);
    }

    #[test]
    fn test_no_rationale_from_regular_comments() {
        let mut parser = SourceParser::new(SourceLanguage::TypeScript).unwrap();
        let result = parser
            .parse(
                r#"
// This is just a regular comment
// Another comment without a prefix
function foo() {}
"#,
            )
            .unwrap();
        assert_eq!(result.rationales.len(), 0);
    }

    /// Every call says where the name it calls stands: a compiler's index
    /// ([`crate::scip`]) is asked about that place.
    #[test]
    fn a_call_knows_the_place_of_the_called_name() {
        use SourceLanguage::*;
        for (language, source, called) in [
            (
                TypeScript,
                "function f(é: Db) {\n  g(); é.find(1); new Db<T>(); a\n    .find(2); h<T>();\n}\n",
                &["g", "find", "Db", "find", "h"][..],
            ),
            (
                Tsx,
                "function F() {\n  return g(a.b.map(h));\n}\n",
                &["g", "map"],
            ),
            (JavaScript, "function f() { g(); a?.b(); }\n", &["g", "b"]),
            (
                Python,
                "def f():\n    g(\"é\"); a.b.find(1)\n    (a\n      .find(2))\n",
                &["g", "find", "find"],
            ),
            (
                Go,
                "package p\n\nfunc f() {\n\tg(); db.Find(1); store.Open[int]()\n}\n",
                &["g", "Find", "Open"],
            ),
            (
                Rust,
                "fn f() {\n    g(); db.find(1); Db::open(); make::<u8>();\n}\n",
                &["g", "find", "open", "make"],
            ),
            (C, "void f() {\n  g(1);\n}\n", &["g"]),
            (
                Cpp,
                "void f() {\n  g(1); db->find(2); ns::open<int>(3);\n}\n",
                &["g", "find", "open"],
            ),
            (
                CSharp,
                "class A {\n  void F() {\n    G(); db.Find(1); new Db(); new Box<int>.Lid();\n  }\n}\n",
                &["G", "Find", "Db", "Lid"],
            ),
            (
                Java,
                "class A {\n  void f() {\n    g(); db.find(1); new Db();\n  }\n}\n",
                &["g", "find", "Db"],
            ),
            (Kotlin, "fun f() {\n  g(); db.find(1)\n}\n", &["g", "find"]),
            (
                Scala,
                "object A {\n  def f() = {\n    g(); db.find(1)\n  }\n}\n",
                &["g", "find"],
            ),
            (Ruby, "def f\n  g(1); db.find(2)\nend\n", &["g", "find"]),
            (
                Php,
                "<?php\nfunction f() {\n  g(); $db->find(1); Db::open();\n}\n",
                &["g", "find", "open"],
            ),
        ] {
            for with_dsl in [false, true] {
                let mut parser = SourceParser::new(language).unwrap();
                let parsed = if with_dsl {
                    parser.parse_with_dsl(source)
                } else {
                    parser.parse(source)
                };
                let calls = parsed.unwrap().calls;
                let lines: Vec<&str> = source.split('\n').collect();
                let mut found: Vec<_> = calls
                    .iter()
                    .map(|call| {
                        let at = call.name_at.unwrap_or_else(|| {
                            panic!("{language:?}: {} has no place", call.callee_name)
                        });
                        let rest = &lines[at.line as usize - 1][at.column as usize..];
                        let is_part = |c: char| c.is_alphanumeric() || c == '_';
                        (at, rest.split(|c| !is_part(c)).next().unwrap())
                    })
                    .collect();
                found.sort();
                let names: Vec<&str> = found.iter().map(|(_, name)| *name).collect();
                if with_dsl {
                    // The rules leave out some calls.
                    let known = |name: &&str| called.contains(name);
                    assert!(names.iter().all(known), "{language:?}: {names:?}");
                } else {
                    assert_eq!(names, called, "{language:?}");
                }
            }
        }
    }
}
