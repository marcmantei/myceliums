//! What a question names: its content words, the identifiers and the files.

use std::borrow::Cow;
use std::collections::BTreeSet;

use crate::navigation::named_identifiers;
use crate::text::prefix_chars;
use crate::tokenize::{tokenize, words};

/// Words that ask or connect and say nothing about the code, in English and
/// German. Words that are common in names (`get`, `find`, `show`) are not
/// here.
const QUESTION_WORDS: &[&str] = &[
    "a",
    "about",
    "after",
    "all",
    "an",
    "and",
    "any",
    "are",
    "as",
    "at",
    "be",
    "been",
    "before",
    "being",
    "between",
    "but",
    "by",
    "can",
    "could",
    "describe",
    "did",
    "do",
    "does",
    "doing",
    "during",
    "each",
    "exactly",
    "explain",
    "for",
    "from",
    "had",
    "has",
    "have",
    "how",
    "i",
    "if",
    "in",
    "into",
    "is",
    "it",
    "its",
    "me",
    "my",
    "of",
    "on",
    "or",
    "our",
    "out",
    "over",
    "please",
    "should",
    "so",
    "some",
    "that",
    "the",
    "their",
    "them",
    "then",
    "there",
    "these",
    "they",
    "this",
    "those",
    "through",
    "to",
    "understand",
    "us",
    "used",
    "via",
    "was",
    "we",
    "were",
    "what",
    "when",
    "where",
    "which",
    "who",
    "whose",
    "why",
    "will",
    "with",
    "within",
    "work",
    "working",
    "works",
    "would",
    "you",
    "your",
    //
    "aber",
    "als",
    "am",
    "auf",
    "aus",
    "bei",
    "beim",
    "bitte",
    "da",
    "das",
    "dass",
    "dem",
    "den",
    "der",
    "des",
    "die",
    "dies",
    "diese",
    "dieser",
    "dieses",
    "durch",
    "ein",
    "eine",
    "einem",
    "einen",
    "einer",
    "eines",
    "er",
    "erklär",
    "erkläre",
    "es",
    "funktioniert",
    "für",
    "genau",
    "hat",
    "ich",
    "im",
    "ist",
    "kann",
    "man",
    "mir",
    "mit",
    "nach",
    "nicht",
    "oder",
    "sich",
    "sie",
    "sind",
    "soll",
    "über",
    "um",
    "und",
    "uns",
    "unser",
    "unsere",
    "vom",
    "von",
    "vor",
    "wann",
    "warum",
    "was",
    "welche",
    "welchem",
    "welchen",
    "welcher",
    "welches",
    "wenn",
    "wer",
    "werden",
    "wie",
    "wieso",
    "wir",
    "wird",
    "wo",
    "wofür",
    "woher",
    "wohin",
    "wozu",
    "zu",
    "zum",
    "zur",
    "zwischen",
];

/// Of a question longer than twice this, so many characters are read at its
/// beginning and at its end. What stands between them is a log or a file that
/// was pasted, and every word of it would be looked for in every symbol.
pub(super) const READ_CHARS: usize = 1_000;
/// Words of a question that count.
const MAX_TERMS: usize = 64;

/// A question about the code, taken apart.
#[derive(Debug, Clone)]
pub(super) struct Question {
    /// What to give a keyword search.
    pub(super) search_text: String,
    /// Its content words, lowercase and split like identifiers, each once, in
    /// alphabetical order.
    pub(super) terms: BTreeSet<String>,
    /// The first byte of each of them.
    starts: Vec<u8>,
    /// Identifier-shaped words (`SessionStore`, `auth.login`, `Foo::bar`).
    pub(super) identifiers: Vec<String>,
    /// Words that look like a file (`src/auth/login.ts`, `login.ts`).
    pub(super) files: Vec<String>,
    /// Whether it asks about tests, which are otherwise left out.
    pub(super) about_tests: bool,
    /// Whether it was too long to be read whole.
    pub(super) is_cut: bool,
}

impl Question {
    pub(super) fn new(text: &str) -> Self {
        let read = beginning_and_end(text);
        let is_cut = matches!(read, Cow::Owned(_));
        let text = read.as_ref();
        let files: Vec<String> = text
            .split_whitespace()
            .filter_map(file_in)
            .map(str::to_string)
            .collect();
        let identifiers = named_identifiers(text)
            .into_iter()
            .filter(|name| !files.iter().any(|file| file.ends_with(name.as_str())))
            .collect();
        let search_text = search_text(text);
        let content = tokenize(&search_text);
        let mut terms = BTreeSet::new();
        // The question stands before or behind what was pasted.
        for word in content
            .iter()
            .zip(content.iter().rev())
            .flat_map(<[_; 2]>::from)
        {
            if terms.len() == MAX_TERMS {
                break;
            }
            terms.insert(word.clone());
        }
        let about_tests = ["test", "tests", "tested", "testing", "spec", "getestet"]
            .iter()
            .any(|word| terms.contains(*word));
        Self {
            search_text,
            starts: terms.iter().map(|term| term.as_bytes()[0]).collect(),
            terms,
            identifiers,
            files,
            about_tests,
            is_cut,
        }
    }

    /// Raises `said`, one value per word of [`terms`](Self::terms), to
    /// `weight` for each word that `text` says. Another form of the word
    /// (`sessions`, `session`) says it almost as well.
    pub(super) fn mark_said(&self, text: &str, weight: f64, said: &mut [f64]) {
        const OTHER_FORM: f64 = 0.9;
        let mut lowered = String::new();
        for word in words(text) {
            let ascii = word.is_ascii();
            let first = word.as_bytes()[0].to_ascii_lowercase();
            // Both an equal word and another form start with the same letter.
            if ascii && !self.starts.contains(&first) {
                continue;
            }
            lowered.clear();
            if ascii {
                lowered.push_str(word);
                lowered.make_ascii_lowercase();
            } else {
                lowered.push_str(&word.to_lowercase());
            }
            for (said, term) in said.iter_mut().zip(&self.terms) {
                if lowered == *term {
                    *said = said.max(weight);
                } else if *said < weight * OTHER_FORM && same_stem(&lowered, term) {
                    *said = weight * OTHER_FORM;
                }
            }
        }
    }
}

/// `text` without the middle of a very long one.
fn beginning_and_end(text: &str) -> Cow<'_, str> {
    if prefix_chars(text, 2 * READ_CHARS).len() == text.len() {
        return Cow::Borrowed(text);
    }
    let beginning = prefix_chars(text, READ_CHARS);
    let end = text.char_indices().rev().nth(READ_CHARS - 1);
    let end = &text[end.map_or(0, |(at, _)| at)..];
    // Not the halves of the words it was cut in.
    let beginning = beginning
        .rsplit_once(char::is_whitespace)
        .map_or(beginning, |(whole, _)| whole);
    let end = end
        .split_once(char::is_whitespace)
        .map_or(end, |(_, whole)| whole);
    Cow::Owned(format!("{beginning}\n{end}"))
}

/// `text` as a search query: without the words that only ask, and a file
/// without its directories and extension, which half the repository shares.
/// `text` itself when nothing else is left.
fn search_text(text: &str) -> String {
    let content: Vec<&str> = text
        .split_whitespace()
        .filter(|word| {
            let bare = word
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase();
            !QUESTION_WORDS.contains(&bare.as_str())
        })
        .map(|word| match file_in(word) {
            Some(file) => stem(file),
            None => word,
        })
        .collect();
    if content.iter().all(|word| words(word).next().is_none()) {
        text.to_string()
    } else {
        content.join(" ")
    }
}

/// Whether two lowercase words are inflections of one: one is the other plus
/// a short ending (`route`, `routes`, `routed`), or both add one
/// (`matching`, `matched`). An ending can double the consonant before it
/// (`pop`, `popped`).
fn same_stem(a: &str, b: &str) -> bool {
    let shared = a.chars().zip(b.chars()).take_while(|(x, y)| x == y);
    let (shared, last) = shared.fold((0, None), |(n, _), (x, _)| (n + 1, Some(x)));
    if shared < 3 {
        return false;
    }
    let rest = |word: &str| word.chars().skip(shared).collect::<String>();
    let (a, b) = (rest(a), rest(b));
    if shared >= 4 && is_ending(&a) && is_ending(&b) {
        return true;
    }
    let (shorter, longer) = if a.len() < b.len() { (a, b) } else { (b, a) };
    shorter.is_empty()
        && longer
            .strip_prefix(|c| Some(c) == last)
            .is_some_and(|ending| !ending.is_empty() && is_ending(ending))
}

fn is_ending(rest: &str) -> bool {
    matches!(
        rest,
        "" | "s"
            | "es"
            | "d"
            | "ed"
            | "e"
            | "r"
            | "rs"
            | "er"
            | "ers"
            | "ing"
            | "ion"
            | "ions"
            | "or"
            | "en"
    )
}

/// The file a word names, without the punctuation around it: a path
/// (`src/auth/login.ts`) or a file name with a known extension.
fn file_in(word: &str) -> Option<&str> {
    let path = word
        .trim_matches(|c: char| !(c.is_alphanumeric() || "/_-+@[]".contains(c)))
        .trim_start_matches('/');
    // `login.ts:12` is a place in the file.
    let path = path.split(':').next()?;
    let (stem, extension) = path.rsplit('/').next()?.rsplit_once('.')?;
    let names_a_file = !stem.is_empty()
        && crate::parser::SourceLanguage::from_extension(extension).is_some()
        // `Foo.c` and `x.m` are members far more often than files.
        && (path.contains('/') || extension.len() > 1);
    names_a_file.then_some(path)
}

/// `login` for `src/auth/login.ts`.
fn stem(file: &str) -> &str {
    let name = file.rsplit('/').next().unwrap_or(file);
    name.split('.').next().unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(text: &str) -> Vec<String> {
        Question::new(text).terms.into_iter().collect()
    }

    #[test]
    fn question_words_are_dropped_in_both_languages() {
        assert_eq!(
            terms("How does the session store expire old sessions?"),
            ["expire", "old", "session", "sessions", "store"]
        );
        assert_eq!(
            terms("Wie funktioniert der SessionStore?"),
            ["session", "store"]
        );
        // Nothing but question words: they are all there is to search for.
        assert_eq!(terms("what does it do"), ["do", "does", "it", "what"]);
    }

    #[test]
    fn a_pasted_log_does_not_make_the_question_longer() {
        let log: String = (0..2_000)
            .map(|i| format!("line{i} failed at step{i}\n"))
            .collect();
        let question = "Why does the session expire?";
        for text in [
            format!("{question}\n{log}"),
            format!("{log}{question}"),
            format!("{log}{question}\n{}", &log[..500]),
        ] {
            let q = Question::new(&text);
            assert!(q.is_cut);
            assert_eq!(q.terms.len(), MAX_TERMS);
            assert!(q.terms.contains("session") && q.terms.contains("expire"));
            assert!(q.search_text.chars().count() <= 2 * READ_CHARS);
        }
        assert!(!Question::new(question).is_cut);
    }

    #[test]
    fn a_long_question_is_not_cut_within_a_word() {
        let text = format!("{} {}", "expire ".repeat(300), "session ".repeat(300));
        assert_eq!(terms(&text), ["expire", "session"]);
        // Without any blank, and with characters of several bytes.
        assert!(Question::new(&"ü".repeat(5_000)).is_cut);
        assert!(!Question::new(&"ü ".repeat(READ_CHARS)).is_cut);
    }

    #[test]
    fn identifiers_and_files_are_told_apart() {
        let q = Question::new("Does `SessionStore.get` in src/auth/session.ts call parse_token?");
        assert_eq!(q.identifiers, ["SessionStore.get", "parse_token"]);
        assert_eq!(q.files, ["src/auth/session.ts"]);
        assert!(!q.about_tests);
        assert!(Question::new("Which tests cover login?").about_tests);
        // A member of a one-letter name is not a C file.
        assert!(Question::new("where is Foo.c set").files.is_empty());
        assert_eq!(Question::new("explain login.py").files, ["login.py"]);
        // Its directories and extension say nothing about it.
        let q = Question::new("what does `./src/auth/login.test.ts:12` check?");
        assert_eq!(q.files, ["src/auth/login.test.ts"]);
        assert_eq!(q.terms.into_iter().collect::<Vec<_>>(), ["check", "login"]);
    }

    #[test]
    fn another_form_of_a_word_says_it_almost_as_well() {
        let q = Question::new("how are routes matched");
        // In the order of the terms: matched, routes.
        let said = |text: &str| {
            let mut said = [0.0; 2];
            q.mark_said(text, 1.0, &mut said);
            said
        };
        assert_eq!(said("matched_routes"), [1.0, 1.0]);
        assert_eq!(said("RouteMatcher.match"), [0.9, 0.9]);
        assert_eq!(said("src/router.ts"), [0.0, 0.9]);
        assert_eq!(said("Database"), [0.0, 0.0]);
        assert!(same_stem("popped", "pop") && same_stem("get", "getting"));
        assert!(!same_stem("call", "calm") && !same_stem("add", "addd"));
        assert!(!same_stem("get", "gets"), "too short to tell");
    }

    #[test]
    fn the_most_prominent_mention_of_a_word_counts() {
        let q = Question::new("sessions");
        let mut said = [0.0];
        q.mark_said("src/session.ts", 0.5, &mut said);
        assert_eq!(said, [0.45]);
        q.mark_said("Sessions", 1.0, &mut said);
        q.mark_said("sessions", 0.5, &mut said);
        assert_eq!(said, [1.0]);
        // The Kelvin sign is a K, though it starts with another byte.
        let q = Question::new("kelvin");
        let mut said = [0.0];
        q.mark_said("\u{212a}elvin", 1.0, &mut said);
        assert_eq!(said, [1.0]);
    }
}
