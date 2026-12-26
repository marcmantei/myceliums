//! The line of a definition that says its name.
//!
//! Annotations stand before it (`@Get("/orders")`, `[HttpGet]`,
//! `#[Route('/orders')]`), take several lines at times, and often mention the
//! name themselves. The punctuation that marks them is much the same in every
//! language that has them, so no grammar is needed to step over them. In
//! JavaScript a name can start with the same: `#send`, `[Symbol.iterator]`.

/// The line of `definition`, counted from 0, that declares `name`: the first
/// after its annotations and comments that says it. When none does, the first
/// that says it at all, or else the first after them.
pub(super) fn declaring_line(definition: &str, name: &str) -> usize {
    let start = after_annotations(definition, name);
    let declared = position_of_word(&definition[start..], name).map(|at| start + at);
    let at = declared.or_else(|| position_of_word(definition, name));
    definition[..at.unwrap_or(start)].matches('\n').count()
}

/// Where the first thing in `text` starts that is `name`, or no annotation
/// and no comment.
fn after_annotations(text: &str, name: &str) -> usize {
    let mut at = 0;
    loop {
        at += text.len() - at - text[at..].trim_start().len();
        let rest = &text[at..];
        if position_of_word(rest, name) == Some(0) {
            return at;
        }
        match annotation(rest).or_else(|| comment(rest)) {
            Some(len) => at += len,
            None => return at,
        }
    }
}

/// The length of the annotation `text` starts with: `@Named.like("this")`,
/// `[LikeThis(1)]` or `#[LikeThis(1)]`.
fn annotation(text: &str) -> Option<usize> {
    if text.starts_with('[') {
        return brackets(text);
    }
    if text.starts_with("#[") {
        return Some(1 + brackets(&text[1..])?);
    }
    let mut len = '@'.len_utf8();
    if !text.starts_with('@') {
        return None;
    }
    loop {
        let rest = &text[len..];
        let name = rest
            .find(|c: char| !(is_word(c) || ".:$".contains(c)))
            .unwrap_or(rest.len());
        // `@Named ("this")` has its arguments behind a blank.
        let opening = rest[name..].trim_start_matches(' ');
        let blanks = rest.len() - name - opening.len();
        let arguments = if opening.starts_with('(') {
            blanks + brackets(opening)?
        } else if blanks == 0 && opening.starts_with('[') {
            brackets(opening)?
        } else {
            0
        };
        len += name + arguments;
        if arguments == 0 {
            return (len > 1).then_some(len);
        }
    }
}

/// The length of the comment `text` starts with.
fn comment(text: &str) -> Option<usize> {
    if let Some(rest) = text.strip_prefix("/*") {
        return Some(2 + rest.find("*/").map_or(rest.len(), |end| end + 2));
    }
    ["//", "--", "#"]
        .iter()
        .any(|mark| text.starts_with(mark))
        .then(|| text.find('\n').unwrap_or(text.len()))
}

/// The length of the bracket `text` starts with and everything up to the one
/// that closes it; `None` when none does.
fn brackets(text: &str) -> Option<usize> {
    let mut open = 0usize;
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        at += match c {
            '"' | '\'' | '`' => string(&text[at..]).unwrap_or(c.len_utf8()),
            '/' => comment(&text[at..]).unwrap_or(c.len_utf8()),
            _ => c.len_utf8(),
        };
        match c {
            '(' | '[' | '{' => open += 1,
            ')' | ']' | '}' => {
                open = open.checked_sub(1)?;
                if open == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
    }
    None
}

/// The length of the string literal `text` starts with; `None` when the quote
/// is only an apostrophe.
fn string(text: &str) -> Option<usize> {
    let quote = text.chars().next()?;
    let long = quote.to_string().repeat(3);
    if let Some(rest) = text.strip_prefix(&long) {
        return Some(long.len() + rest.find(&long)? + long.len());
    }
    let mut chars = text.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '\n' if quote != '`' => return None,
            _ if c == quote => return Some(at + c.len_utf8()),
            _ => {}
        }
    }
    None
}

/// Where `text` says `name` as a word of its own.
fn position_of_word(text: &str, name: &str) -> Option<usize> {
    let joins = |inside: Option<char>, outside: Option<char>| {
        inside.is_some_and(is_word) && outside.is_some_and(is_word)
    };
    let found = text.match_indices(name).find(|&(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + name.len()..].chars().next();
        !joins(name.chars().next(), before) && !joins(name.chars().next_back(), after)
    });
    found.map(|(at, _)| at)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The line of `definition` that declares `name`.
    fn declares<'d>(definition: &'d str, name: &str) -> &'d str {
        let line = declaring_line(definition, name);
        definition.lines().nth(line).unwrap().trim()
    }

    #[test]
    fn an_annotation_that_says_the_name_is_not_the_declaration() {
        // C#
        let delete = "[HttpDelete(\"{id}\")]\npublic IActionResult Delete(int id) {";
        assert_eq!(
            declares(delete, "Delete"),
            "public IActionResult Delete(int id) {"
        );
        // Java, over several lines, with brackets in strings and comments
        let list = "@Operation(\n  operationId = \"listOrders\", // :)\n  summary = \"Lists :) them\"\n)\n@GetMapping\npublic List<Order> listOrders() {";
        assert_eq!(
            declares(list, "listOrders"),
            "public List<Order> listOrders() {"
        );
        // PHP
        let route = "#[Route('/order/{id}/list', name: 'order_list')]\npublic function list() {";
        assert_eq!(declares(route, "list"), "public function list() {");
        // Python
        let view = "@app.route(\"/show\").guard(show)\n@cached\ndef show():";
        assert_eq!(declares(view, "show"), "def show():");
        // TypeScript
        let resize = "@HostListener('window:resize', ['$event'])\n/** Runs on resize. */\n// resize\nresize(event) {";
        assert_eq!(declares(resize, "resize"), "resize(event) {");
        // Kotlin
        let rule = "@get:Rule(\"\"\"\nrule)\n\"\"\")\n@Suppress (\"rule\")\nval rule = 1";
        assert_eq!(declares(rule, "rule"), "val rule = 1");
        // Rust and C++
        assert_eq!(declares("#[test]\nfn test() {", "test"), "fn test() {");
        assert_eq!(
            declares("[[nodiscard]]\nint size() {", "size"),
            "int size() {"
        );
    }

    #[test]
    fn an_annotation_can_stand_on_the_line_of_the_declaration() {
        assert_eq!(
            declares("@Deprecated int last() {\n  return last();\n}", "last"),
            "@Deprecated int last() {"
        );
        assert_eq!(
            declares("@interface Order {", "Order"),
            "@interface Order {"
        );
        assert_eq!(
            declares("@Input() name: string;", "name"),
            "@Input() name: string;"
        );
    }

    #[test]
    fn the_name_can_stand_below_the_first_line() {
        let main = "static int\nmain(void)\n{";
        assert_eq!(declares(main, "main"), "main(void)");
        // As a word of its own.
        let get = "function target<\n  T,\n>(widget: T) {\n  get();";
        assert_eq!(declares(get, "get"), "get();");
    }

    #[test]
    fn a_name_that_is_not_declared_in_words() {
        // JavaScript: one can start like an annotation or a comment.
        let iterator = "@log()\n[Symbol.iterator]() {\n  return this.items[Symbol.iterator]();";
        assert_eq!(
            declares(iterator, "[Symbol.iterator]"),
            "[Symbol.iterator]() {"
        );
        let private = "/** #send() */\n#send() {\n  this.#send();";
        assert_eq!(declares(private, "#send"), "#send() {");
        assert_eq!(
            declares("bool operator==(const X& x) {", "operator=="),
            "bool operator==(const X& x) {"
        );
        // One the parser made up: the first line that is no annotation.
        assert_eq!(
            declares("@Memo\nexport default () => {", "default_1"),
            "export default () => {"
        );
    }

    #[test]
    fn what_is_not_closed_is_no_annotation() {
        assert_eq!(annotation("@Get(\"/orders\""), None);
        assert_eq!(annotation("[HttpGet"), None);
        assert_eq!(annotation("@"), None);
        assert_eq!(annotation("@ x"), None);
        // An apostrophe opens no string.
        assert_eq!(brackets("(it's) x"), Some("(it's)".len()));
    }

    proptest! {
        #[test]
        fn any_text_has_a_declaring_line(
            text in "[@#\\[\\](){}\"'`/*\\\\a-c \\nü-]{0,60}",
            name in "[a-cü(]{0,3}",
        ) {
            let line = declaring_line(&text, &name);
            prop_assert!(line <= text.matches('\n').count());
        }
    }
}
