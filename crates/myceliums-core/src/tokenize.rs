//! Code-aware tokenization for lexical search.
//!
//! Splits text into lowercase tokens on word boundaries **and** on the internal
//! boundaries of programming identifiers (`snake_case`, `camelCase`,
//! `PascalCase`, `SCREAMING_SNAKE`, and digit runs). This lets a query like
//! `"user name"` match the identifier `get_user_name`, while keeping tokens
//! whole so `"cat"` no longer matches `concatenate`.
//!
//! The tokenizer is deliberately dependency-free and deterministic: the same
//! input always yields the same token sequence.

/// Split `text` into lowercase tokens.
///
/// A token is a maximal run of ASCII/Unicode alphanumerics. Identifier-internal
/// case and digit boundaries additionally split a run into sub-tokens, so
/// `get_user_name` yields `["get", "user", "name"]` and `parseHTTPResponse2`
/// yields `["parse", "http", "response", "2"]`.
///
/// Returns tokens in order of appearance. Empty input yields an empty vector.
pub fn tokenize(text: &str) -> Vec<String> {
    words(text).map(str::to_lowercase).collect()
}

/// The tokens of `text` as [`tokenize`] splits them, but in their original
/// case and borrowed from `text`: counting the words of a large text needs no
/// copy of each one.
pub fn words(text: &str) -> Words<'_> {
    Words { text, pos: 0 }
}

/// Iterator returned by [`words`].
#[derive(Debug, Clone)]
pub struct Words<'a> {
    text: &'a str,
    /// Byte offset of the first character not read yet.
    pos: usize,
}

impl<'a> Iterator for Words<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let mut prev = loop {
            let c = char_at(self.text, self.pos)?;
            if c.is_alphanumeric() {
                break c;
            }
            self.pos += c.len_utf8();
        };
        let start = self.pos;
        self.pos += prev.len_utf8();
        while let Some(cur) = word_char_at(self.text, self.pos) {
            let after = self.pos + cur.len_utf8();
            if is_boundary(prev, cur, || word_char_at(self.text, after)) {
                break;
            }
            self.pos = after;
            prev = cur;
        }
        Some(&self.text[start..self.pos])
    }
}

/// The character starting at byte `at`, `None` at the end of `text`.
fn char_at(text: &str, at: usize) -> Option<char> {
    match text.as_bytes().get(at)? {
        ascii if ascii.is_ascii() => Some(*ascii as char),
        _ => text[at..].chars().next(),
    }
}

/// [`char_at`] when it belongs to a word.
fn word_char_at(text: &str, at: usize) -> Option<char> {
    char_at(text, at).filter(|c| c.is_alphanumeric())
}

/// Whether a word splits between its characters `prev` and `cur`; `next` is
/// the one after `cur`, read only where the split depends on it.
///
/// - lower→upper: `userName`  -> `user`, `name`
/// - upper→upper→lower: `HTTPServer` -> `http`, `server`
/// - letter↔digit: `utf8`     -> `utf`, `8`; `2fa` -> `2`, `fa`
fn is_boundary(prev: char, cur: char, next: impl FnOnce() -> Option<char>) -> bool {
    let prev_digit = prev.is_numeric();
    let cur_digit = cur.is_numeric();

    // Letter <-> digit transitions are always boundaries: utf8 -> utf, 8.
    if prev_digit != cur_digit {
        return true;
    }
    // Within digits, no further splitting.
    if cur_digit {
        return false;
    }

    let cur_upper = cur.is_uppercase();
    if !cur_upper {
        return false;
    }
    // lower -> Upper: userName -> user | Name
    if !prev.is_uppercase() {
        return true;
    }
    // Upper -> Upper -> lower: HTTPServer -> HTTP | Server. Split before the
    // last uppercase that begins a new lowercase word.
    next().is_some_and(char::is_lowercase)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<String> {
        tokenize(s)
    }

    #[test]
    fn plain_words_lowercased() {
        assert_eq!(toks("Hello World"), vec!["hello", "world"]);
    }

    #[test]
    fn snake_case_splits() {
        assert_eq!(toks("get_user_name"), vec!["get", "user", "name"]);
    }

    #[test]
    fn screaming_snake_splits() {
        assert_eq!(toks("MAX_RETRY_COUNT"), vec!["max", "retry", "count"]);
    }

    #[test]
    fn camel_case_splits() {
        assert_eq!(toks("getUserName"), vec!["get", "user", "name"]);
    }

    #[test]
    fn pascal_case_splits() {
        assert_eq!(toks("HttpResponse"), vec!["http", "response"]);
    }

    #[test]
    fn acronym_boundary() {
        assert_eq!(toks("parseHTTPResponse"), vec!["parse", "http", "response"]);
    }

    #[test]
    fn digit_boundaries() {
        assert_eq!(toks("utf8"), vec!["utf", "8"]);
        assert_eq!(toks("2fa"), vec!["2", "fa"]);
        assert_eq!(toks("sha256sum"), vec!["sha", "256", "sum"]);
    }

    #[test]
    fn punctuation_separates() {
        assert_eq!(toks("a.b(c, d)"), vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn empty_input() {
        assert!(toks("").is_empty());
        assert!(toks("   ").is_empty());
    }

    #[test]
    fn cat_does_not_split_concatenate() {
        // The whole word is one token; a "cat" query token cannot match it.
        assert_eq!(toks("concatenate"), vec!["concatenate"]);
    }

    #[test]
    fn unicode_word() {
        assert_eq!(toks("naïveimpl"), vec!["naïveimpl"]);
    }

    #[test]
    fn words_keep_their_case_and_borrow() {
        let text = "parseHTTPResponse2(ÄnderungsLog, ßX)";
        assert_eq!(
            words(text).collect::<Vec<_>>(),
            [
                "parse",
                "HTTP",
                "Response",
                "2",
                "Änderungs",
                "Log",
                "ß",
                "X"
            ]
        );
        assert!(words("  .,;  ").next().is_none());
    }

    /// The splitter before [`words`], with its own copy of the rules: one
    /// `String` per word and per token.
    fn tokenize_by_copying(text: &str) -> Vec<String> {
        fn splits(prev: char, cur: char, next: Option<char>) -> bool {
            if prev.is_numeric() != cur.is_numeric() {
                return true;
            }
            if cur.is_numeric() {
                return false;
            }
            let (prev_upper, cur_upper) = (prev.is_uppercase(), cur.is_uppercase());
            (!prev_upper && cur_upper)
                || (prev_upper && cur_upper && matches!(next, Some(n) if n.is_lowercase()))
        }
        fn split(word: &str, out: &mut Vec<String>) {
            let chars: Vec<char> = word.chars().collect();
            let mut start = 0;
            for i in 1..chars.len() {
                if splits(chars[i - 1], chars[i], chars.get(i + 1).copied()) {
                    out.push(chars[start..i].iter().collect::<String>().to_lowercase());
                    start = i;
                }
            }
            out.push(chars[start..].iter().collect::<String>().to_lowercase());
        }
        let mut tokens = Vec::new();
        let mut word = String::new();
        for ch in text.chars() {
            if ch.is_alphanumeric() {
                word.push(ch);
            } else if !word.is_empty() {
                split(&word, &mut tokens);
                word.clear();
            }
        }
        if !word.is_empty() {
            split(&word, &mut tokens);
        }
        tokens
    }

    proptest::proptest! {
        /// Any text, and text made of the characters the rules turn on.
        #[test]
        fn borrowed_words_are_the_copied_tokens(
            any in ".*",
            code in "[a-zA-Z0-9_ .ßÄéΣςIiİı\u{212A}Ⅳⓐǅªⅳ٣-]{0,60}",
        ) {
            proptest::prop_assert_eq!(tokenize(&any), tokenize_by_copying(&any));
            proptest::prop_assert_eq!(tokenize(&code), tokenize_by_copying(&code));
        }
    }
}
