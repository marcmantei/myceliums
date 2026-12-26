//! What the text of a SCIP symbol says.
//!
//! `scip-typescript npm hono 4.13.18 src/`context.ts`/Context#json().` is a
//! scheme, a package (its manager, name and version) and descriptors: a
//! directory, a file, a type and a method. `local 12` is something no other
//! file can see. The grammar is in
//! [`scip.proto`](https://github.com/scip-code/scip/blob/v0.10.0/scip.proto).

/// A symbol that has a meaning in its own file only.
pub(super) fn is_local(symbol: &str) -> bool {
    symbol.starts_with("local ")
}

/// The scheme, manager and name of the package `symbol` belongs to. Not its
/// version: two indexes of one project need not have been made at one commit.
pub(super) fn package(symbol: &str) -> Option<&str> {
    let end = parts(symbol).nth(2)?;
    Some(&symbol[..end])
}

/// What the code calls `symbol`: the name in its last descriptor. As the
/// symbol writes it: a backtick in the name is doubled.
pub(super) fn name(symbol: &str) -> Option<&str> {
    let start = parts(symbol).nth(3)? + 1;
    last_name(symbol.get(start..)?).map(|(_, name)| name)
}

/// The type that the constructor `symbol` makes: `…/Context#` of
/// `…/Context#`<constructor>`().` or `…/Context#`<init>`(+1).`.
pub(super) fn constructed(symbol: &str) -> Option<&str> {
    let (of, name) = last_name(symbol)?;
    let is_constructor = symbol.ends_with(").") && name.starts_with('<');
    (is_constructor && of.ends_with('#')).then_some(of)
}

/// The ends of the parts that single spaces separate; two spaces stand for a
/// space in a part.
fn parts(symbol: &str) -> impl Iterator<Item = usize> + '_ {
    let mut from = 0;
    std::iter::from_fn(move || loop {
        let space = from + symbol.get(from..)?.find(' ')?;
        let is_double = symbol[space + 1..].starts_with(' ');
        from = space + 1 + usize::from(is_double);
        if !is_double {
            return Some(space);
        }
    })
}

/// The name in the last of `descriptors`, and what is before it.
fn last_name(descriptors: &str) -> Option<(&str, &str)> {
    let inner = if let Some(method) = descriptors.strip_suffix(").") {
        // `name(+1).`: the second of several methods with that name.
        &method[..method.rfind('(')?]
    } else {
        // `name/`, `name#`, `name.`, `name:`, `name!`, `[name]`, `(name)`.
        let last = descriptors.chars().next_back()?;
        &descriptors[..descriptors.len() - last.len_utf8()]
    };
    let start = match inner.strip_suffix('`') {
        Some(escaped) => opening_backtick(escaped)?,
        None => inner
            .char_indices()
            .rev()
            .find(|(_, c)| !c.is_alphanumeric() && !matches!(c, '_' | '+' | '-' | '$'))
            .map_or(0, |(at, c)| at + c.len_utf8()),
    };
    let name = inner[start..].trim_matches('`');
    (!name.is_empty()).then_some((&inner[..start], name))
}

/// The last backtick in `text` that is not doubled.
fn opening_backtick(text: &str) -> Option<usize> {
    let mut end = text.len();
    loop {
        let at = text[..end].rfind('`')?;
        if !text[..at].ends_with('`') {
            return Some(at);
        }
        end = at - 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An index is a file from anywhere: no text in it may stop the analysis.
    #[test]
    fn every_text_can_be_read() {
        let characters: Vec<char> = "a é日 `` ()<>[]/#.:!+".chars().collect();
        let mut seed = 219_u64;
        for length in 0..40_000 {
            let symbol: String = (0..length % 24)
                .map(|_| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    characters[(seed >> 33) as usize % characters.len()]
                })
                .collect();
            for symbol in [symbol.clone(), format!("s npm app 1 {symbol}")] {
                for part in [package(&symbol), name(&symbol), constructed(&symbol)] {
                    assert!(symbol.contains(part.unwrap_or_default()), "{symbol}");
                }
            }
        }
    }

    #[test]
    fn a_symbol_names_what_it_stands_for() {
        for (symbol, expected) in [
            ("scip-x npm app 1 `a.x`/Café#öffne().", "öffne"),
            (
                "scip-go gomod github.com/a/b v1 `github.com/a/b`/Engine#",
                "Engine",
            ),
            (
                "scip-go gomod github.com/a/b v1 `github.com/a/b`/Engine#Run().",
                "Run",
            ),
            ("scip-java maven g/a 1 com/acme/Repo#find(+1).", "find"),
            ("scip-typescript npm hono 4 src/`http.ts`/Error0:", "Error0"),
            (
                "scip-python python flask 0 `src.flask.app`/Flask#run().(port)",
                "port",
            ),
            ("rust-analyzer cargo a 0.1 store/Repo#[T]", "T"),
            ("rust-analyzer cargo a 0.1 macros/check!", "check"),
            ("scip-typescript npm . . `a``b.ts`/", "a``b.ts"),
        ] {
            assert_eq!(name(symbol), Some(expected), "{symbol}");
        }
        for broken in [
            "",
            "local 1",
            "a b c d",
            "a b c d ",
            "a b c d ().",
            "a b c d `x",
        ] {
            assert_eq!(name(broken).filter(|n| *n != "x"), None, "{broken}");
        }
    }

    #[test]
    fn a_constructor_makes_its_type() {
        let fail = "scip-typescript npm hono 4 src/`http.ts`/Fail#";
        for constructor in ["`<constructor>`().", "`<init>`(+2)."] {
            let symbol = format!("{fail}{constructor}");
            assert_eq!(constructed(&symbol), Some(fail), "{constructor}");
        }
        for other in ["", "json().", "`<x>`/"] {
            assert_eq!(constructed(&format!("{fail}{other}")), None, "{other}");
        }
    }

    #[test]
    fn a_package_is_its_manager_and_name() {
        let of = |symbol| package(symbol);
        assert_eq!(of("s npm hono 4.1 src/a."), of("s npm hono 4.2 src/b."));
        assert_ne!(of("s npm hono 4.1 src/a."), of("s npm react 4.1 src/a."));
        // A space in the name is written twice.
        assert_eq!(of("s npm my  lib 1 a."), Some("s npm my  lib"));
        assert_eq!(of("s npm"), None);
        assert!(is_local("local 3") && !is_local("s npm hono 4.1 local/"));
    }
}
