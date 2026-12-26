//! What a question names: its content words, the identifiers and the files.

use std::borrow::Cow;
use std::collections::BTreeSet;

use super::glossary;
use crate::navigation::named_identifiers;
use crate::text::prefix_chars;
use crate::tokenize::{tokenize, words};

/// Words that ask or connect and say nothing about the code, in English and
/// German. Words that are common in names (`get`, `find`, `show`) are not
/// here.
const QUESTION_WORDS: &[&str] = &[
    "a",
    "about",
    "actually",
    "after",
    "all",
    "also",
    "an",
    "and",
    "any",
    "anything",
    "are",
    "aren",
    "as",
    "at",
    "be",
    "because",
    "been",
    "before",
    "being",
    "between",
    "but",
    "by",
    "can",
    "could",
    "couldn",
    "describe",
    "did",
    "didn",
    "do",
    "does",
    "doesn",
    "doing",
    "don",
    "during",
    "each",
    "every",
    "everything",
    "exactly",
    "explain",
    "explained",
    "explains",
    "for",
    "from",
    "had",
    "happen",
    "happening",
    "happens",
    "has",
    "hasn",
    "have",
    "haven",
    "how",
    "i",
    "if",
    "in",
    "instead",
    "into",
    "is",
    "isn",
    "it",
    "its",
    "just",
    "let",
    "me",
    "mean",
    "means",
    "more",
    "most",
    "much",
    "my",
    "need",
    "needs",
    "now",
    "of",
    "on",
    "only",
    "or",
    "other",
    "our",
    "out",
    "over",
    "own",
    "please",
    "really",
    "same",
    "should",
    "shouldn",
    "so",
    "some",
    "still",
    "such",
    "take",
    "takes",
    "than",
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
    "too",
    "understand",
    "understanding",
    "up",
    "us",
    "used",
    "very",
    "via",
    "want",
    "wants",
    "was",
    "wasn",
    "we",
    "were",
    "weren",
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
    "without",
    "won",
    "work",
    "working",
    "works",
    "would",
    "wouldn",
    "yet",
    "you",
    "your",
    //
    "ab",
    "aber",
    "alle",
    "allem",
    "allen",
    "aller",
    "alles",
    "als",
    "am",
    "andere",
    "anderen",
    "auch",
    "auf",
    "aus",
    "ausserhalb",
    "außerhalb",
    "bei",
    "beim",
    "bereits",
    "bevor",
    "bitte",
    "brauche",
    "brauchen",
    "braucht",
    "da",
    "dabei",
    "dafür",
    "damit",
    "danach",
    "dann",
    "daran",
    "daraus",
    "darin",
    "das",
    "dass",
    "davon",
    "dem",
    "den",
    "denn",
    "der",
    "deren",
    "des",
    "dessen",
    "dich",
    "die",
    "dies",
    "diese",
    "dieser",
    "dieses",
    "dir",
    "doch",
    "du",
    "durch",
    "eigene",
    "eigenen",
    "eigentlich",
    "ein",
    "eine",
    "einem",
    "einen",
    "einer",
    "eines",
    "einfach",
    "er",
    "erklär",
    "erkläre",
    "erklären",
    "erklärst",
    "es",
    "etwas",
    "euch",
    "funktionieren",
    "funktioniert",
    "für",
    "geht",
    "genau",
    "gerade",
    "gibt",
    "haben",
    "hat",
    "hier",
    "ich",
    "ihr",
    "ihre",
    "im",
    "immer",
    "ist",
    "jede",
    "jeden",
    "jeder",
    "jedes",
    "jetzt",
    "kann",
    "kannst",
    "kein",
    "keine",
    "keinen",
    "kommen",
    "kommt",
    "können",
    "könnte",
    "könntest",
    "lass",
    "läuft",
    "machen",
    "macht",
    "mal",
    "man",
    "mehr",
    "mein",
    "meine",
    "meinen",
    "mich",
    "mir",
    "mit",
    "muss",
    "müssen",
    "nach",
    "nicht",
    "noch",
    "nochmal",
    "nun",
    "nur",
    "ob",
    "oder",
    "ohne",
    "passiert",
    "schau",
    "schon",
    "sehen",
    "sein",
    "seine",
    "selbst",
    "sich",
    "sie",
    "sind",
    "sobald",
    "soll",
    "sollen",
    "sollte",
    "sonst",
    "soweit",
    "steht",
    "um",
    "und",
    "uns",
    "unser",
    "unsere",
    "unter",
    "verstehe",
    "verstehen",
    "viel",
    "viele",
    "vielleicht",
    "vom",
    "von",
    "vor",
    "wann",
    "warum",
    "wegen",
    "weil",
    "welch",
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
    "wohl",
    "wozu",
    "wurde",
    "wurden",
    "während",
    "zeig",
    "zeige",
    "zeigen",
    "zu",
    "zum",
    "zur",
    "zwischen",
    "über",
    "überhaupt",
];

/// Of a question longer than twice this, so many characters are read at its
/// beginning and at its end. What stands between them is a log or a file that
/// was pasted, and every word of it would be looked for in every symbol.
pub(super) const READ_CHARS: usize = 1_000;
/// Words of a question that count.
const MAX_TERMS: usize = 64;

/// Names of products and languages that are written like identifiers. They
/// name one only in backticks.
const PRODUCTS: &[&str] = &[
    "BigQuery",
    "ChatGPT",
    "CloudFront",
    "DevOps",
    "DynamoDB",
    "GitHub",
    "GitLab",
    "GraphQL",
    "JavaScript",
    "LinkedIn",
    "MacBook",
    "MongoDB",
    "MySQL",
    "OpenAI",
    "PayPal",
    "PostgreSQL",
    "PowerShell",
    "SQLite",
    "TypeScript",
    "WhatsApp",
    "WordPress",
    "YouTube",
    "iOS",
    "iPhone",
    "macOS",
];

/// Names that in backticks are a branch rather than a function.
const BRANCHES: &[&str] = &["dev", "develop", "main", "master"];

/// A question about the code, taken apart.
#[derive(Debug, Clone)]
pub(super) struct Question {
    /// What to give a keyword search.
    pub(super) search_text: String,
    /// Its content words, lowercase and split like identifiers, each once, in
    /// alphabetical order.
    pub(super) terms: BTreeSet<String>,
    /// What can say them.
    forms: Vec<Form>,
    /// Identifier-shaped words (`SessionStore`, `auth.login`, `Foo::bar`), and
    /// any that stands alone in backticks.
    pub(super) identifiers: Vec<String>,
    /// Words that look like a file (`src/auth/login.ts`, `login.ts`).
    pub(super) files: Vec<String>,
    /// Whether nothing is left of it without the words that only ask; they
    /// are then its content words.
    pub(super) only_asks: bool,
    /// Whether it asks about tests, which are otherwise left out.
    pub(super) about_tests: bool,
    /// Whether it was too long to be read whole.
    pub(super) is_cut: bool,
}

/// A word that says one of the question's words: the word itself, or for a
/// German one what code calls it.
#[derive(Debug, Clone)]
struct Form {
    word: String,
    /// The place of the word it says in [`Question::terms`].
    term: usize,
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
        let quoted = quoted_names(text);
        let mut identifiers = named_identifiers(text);
        identifiers.retain(|name| {
            !quoted.contains(&name.as_str())
                && !PRODUCTS.contains(&name.as_str())
                && !files.iter().any(|file| file.ends_with(name.as_str()))
        });
        let quoted = quoted.iter().map(|name| name.to_string());
        identifiers.splice(..0, quoted);
        let content = content(text);
        let only_asks = words(&content).next().is_none();
        let mut search_text = if only_asks { text.to_string() } else { content };
        let said = tokenize(&search_text);
        let mut terms = BTreeSet::new();
        // The question stands before or behind what was pasted.
        for word in said.iter().zip(said.iter().rev()).flat_map(<[_; 2]>::from) {
            if terms.len() == MAX_TERMS {
                break;
            }
            terms.insert(word.clone());
        }
        let mut forms: Vec<Form> = Vec::new();
        for (term, word) in terms.iter().enumerate() {
            forms.push(Form {
                word: word.clone(),
                term,
            });
            for word in glossary::in_code(word) {
                forms.push(Form {
                    word: word.to_string(),
                    term,
                });
                search_text.push(' ');
                search_text.push_str(word);
            }
        }
        let about_tests = ["test", "tests", "tested", "testing", "spec", "getestet"]
            .iter()
            .any(|word| terms.contains(*word));
        Self {
            search_text,
            forms,
            terms,
            identifiers,
            files,
            only_asks,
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
            // Both an equal word and an inflected one start with the same
            // letter.
            if ascii && !self.forms.iter().any(|f| f.word.as_bytes()[0] == first) {
                continue;
            }
            lowered.clear();
            if ascii {
                lowered.push_str(word);
                lowered.make_ascii_lowercase();
            } else {
                lowered.push_str(&word.to_lowercase());
            }
            for form in &self.forms {
                let said = &mut said[form.term];
                if lowered == form.word {
                    *said = said.max(weight);
                } else if *said < weight * OTHER_FORM && same_stem(&lowered, &form.word) {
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

/// The names that stand alone in backticks, each once.
fn quoted_names(text: &str) -> Vec<&str> {
    let mut names = Vec::new();
    for quoted in text.split('`').skip(1).step_by(2) {
        let name = quoted.trim_end_matches("()");
        let is_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | ':');
        if name.len() > 2
            && name.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '$'))
            && name.chars().all(is_name)
            && file_in(name).is_none()
            && !BRANCHES.contains(&name)
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    names
}

/// `text` without the words that only ask and those that are only numbers,
/// and a file without its directories and extension, which half the repository
/// shares.
fn content(text: &str) -> String {
    let content: Vec<&str> = text
        .split_whitespace()
        .filter(|word| {
            let bare = word
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase();
            // `what's`, `don't`.
            let bare = bare.split(['\'', '\u{2019}']).next().unwrap_or(&bare);
            !is_small_number(bare) && !QUESTION_WORDS.contains(&bare)
        })
        .map(|word| match file_in(word) {
            Some(file) => stem(file),
            None => word,
        })
        .collect();
    content.join(" ")
}

/// Whether `word` counts something (`2`) or is a version or a time (`v3.2.0`,
/// `10:30`). Longer numbers (`404`) can be what the code is about.
fn is_small_number(word: &str) -> bool {
    word.strip_prefix('v')
        .unwrap_or(word)
        .split(['.', ':', '/', '-'])
        .all(|part| (1..3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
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
    fn a_small_number_is_no_content() {
        assert_eq!(
            terms("why are 2 of the 14 tests red since v3.2.0, #7 and #142"),
            ["142", "red", "since", "tests"]
        );
        assert_eq!(
            terms("does oauth2 return 401"),
            ["2", "401", "oauth", "return"]
        );
    }

    #[test]
    fn a_product_is_an_identifier_only_in_backticks() {
        let names = |text: &str| Question::new(text).identifiers;
        assert!(names("open an issue on GitHub about TypeScript").is_empty());
        assert_eq!(names("who calls `GitHub`, not GitLab"), ["GitHub"]);
        assert_eq!(
            names("GitHubClient and GitHub.fetch"),
            ["GitHubClient", "GitHub.fetch"]
        );
    }

    #[test]
    fn any_word_is_a_name_when_it_stands_alone_in_backticks() {
        let names = |text: &str| Question::new(text).identifiers;
        assert_eq!(
            names("who calls `jsonify()` or `Abort`?"),
            ["jsonify", "Abort"]
        );
        assert_eq!(names("load_user and `jsonify`"), ["jsonify", "load_user"]);
        for no_name in [
            "who calls jsonify",
            "rebase onto `main`",
            "run `cargo test` and `ls -la`",
            "`404`, `x` or ``",
            "an open ` at the end",
        ] {
            assert!(names(no_name).is_empty(), "{no_name}");
        }
        assert!(names("clean up `session.ts`").is_empty(), "a file");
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
