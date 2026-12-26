//! Whether a prompt to a coding agent asks about the code of a repository
//! (#218).
//!
//! An agent that gets the source together with the prompt has it before its
//! first step. But most prompts are about something else ("go on", "commit
//! this", "how do I install Docker"), and text that is added to one is read
//! again with every later step of the session. So a prompt gets source only
//! when the index says its words ([`Fit`]): what is not in the index cannot
//! be meant, however much the prompt sounds like a question about code.
//!
//! A large index says two words of nearly every sentence somewhere, and the
//! longer the sentence, the more of it. Two things tell what it says by chance
//! from what the project has: the words are so rare together that chance does
//! not explain it, or the symbols that say most of them are in one file.
//!
//! The thresholds were chosen with `prompt-eval` on the development half of
//! the labelled prompts (`crates/myceliums-benchmarks/real-repos/prompts.json`),
//! in indexes of 700 to 40,000 functions and types.

use super::fit::Fit;
use super::question::Question;

/// Words that meet in one symbol of an index are no chance from here on
/// ([`Fit::evidence`]).
const MIN_EVIDENCE: f64 = 4.0;
/// With less evidence one symbol must say this share of the prompt's words,
/// and more than one of them,
const MIN_SHARE: f64 = 0.4;
/// and more than this part of the symbols that fit best must be in one file.
const MIN_IN_ONE_FILE: f64 = 0.5;
/// One word in common says nothing, unless it is all that "how does X work"
/// asks for, and a symbol is called so.
const MIN_SHARE_OF_ONE_WORD: f64 = 0.9;
/// A longer text is a task description or was pasted, not a question.
const MAX_CHARS: usize = 2_000;
const EXPLAIN: &[&str] = &[
    "describe",
    "explain",
    "beschreib",
    "beschreibe",
    "beschreiben",
    "erklär",
    "erkläre",
    "erklären",
];

/// What a user typed to a coding agent.
#[derive(Debug, Clone)]
pub struct Prompt {
    words: String,
}

impl Prompt {
    /// The user's own words in `prompt`, which may also hold pasted text, a
    /// message of another agent or what an editor adds. `None` when they are a
    /// command for the agent, too long for a question, or say so little
    /// ("yes", "what do you mean?") that no index can fit them.
    pub fn new(prompt: &str) -> Option<Self> {
        let words = own_words(prompt).trim().to_string();
        if words.is_empty() || words.chars().count() > MAX_CHARS || is_command(&words) {
            return None;
        }
        let prompt = Self { words };
        let best = Fit::best(&Question::new(&prompt.words));
        prompt.is_about(best).then_some(prompt)
    }

    /// The words, as a question for [`Explorer`](super::Explorer).
    pub fn question(&self) -> &str {
        &self.words
    }

    /// Whether it asks about the code of an index that fits it like this.
    pub fn is_about(&self, fit: Fit) -> bool {
        let says_enough = match fit.words {
            0 => false,
            1 => fit.share >= MIN_SHARE_OF_ONE_WORD && self.asks_how_it_works(),
            _ => fit.share >= MIN_SHARE,
        };
        fit.named
            || fit.evidence >= MIN_EVIDENCE
            || says_enough && fit.in_one_file > MIN_IN_ONE_FILE
    }

    /// Whether it is "explain X" or "how does X work", and not "how do I make
    /// it work".
    fn asks_how_it_works(&self) -> bool {
        let words = self.words.to_lowercase();
        let words: Vec<&str> = words
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        let has = |wanted: &[&str]| words.iter().any(|word| wanted.contains(word));
        let works = words.windows(2).any(|pair| {
            matches!(pair[1], "work" | "works") && !matches!(pair[0], "it" | "that" | "this")
        });
        has(EXPLAIN)
            || has(&["how"]) && works
            || has(&["wie"]) && has(&["funktioniert", "funktionieren"])
    }
}

/// `/review 12` or `!ls`; a path (`/src/main.rs`) is none.
fn is_command(words: &str) -> bool {
    let first = words.split_whitespace().next().unwrap_or_default();
    match first.strip_prefix('/') {
        Some(name) => !name.contains(['/', '.']),
        None => first.starts_with('!'),
    }
}

/// `prompt` without what the user did not write: what is between a tag and its
/// closing tag (`<pasted_content id="1">`, `<task-notification>`) or in a code
/// fence, and lines that start with `>`.
fn own_words(prompt: &str) -> String {
    let mut own = String::new();
    let mut starts_line = true;
    let mut rest = prompt;
    while let Some(at) = rest.find(['<', '`', '~', '>']) {
        let (before, block) = rest.split_at(at);
        own.push_str(before);
        // More than a question holds: the rest does not matter.
        if own.len() > MAX_CHARS * char::MAX.len_utf8() {
            break;
        }
        let line = before.rsplit('\n').next().unwrap_or(before);
        starts_line = (starts_line || line.len() < before.len()) && line.trim().is_empty();
        let end = match block.as_bytes()[0] {
            b'<' => tagged(block, starts_line),
            b'>' if starts_line => block.find('\n').or(Some(block.len())),
            b'>' => None,
            _ => fenced(block),
        };
        if end.is_none() {
            own.push_str(&block[..1]);
            starts_line = false;
        }
        rest = &block[end.unwrap_or(1)..];
    }
    own + rest
}

/// The end of the code fence at the start of `text`: where it is closed in the
/// same line, or by a later line that starts with it, or by nothing.
fn fenced(text: &str) -> Option<usize> {
    let fence = ["```", "~~~"].into_iter().find(|f| text.starts_with(f))?;
    let mut at = fence.len();
    for (n, line) in text[at..].split_inclusive('\n').enumerate() {
        let closing = line.find(fence);
        if let Some(closing) = closing.filter(|c| n == 0 || line[..*c].trim().is_empty()) {
            return Some(at + closing + fence.len());
        }
        at += line.len();
    }
    Some(text.len())
}

/// The end of what the tag at the start of `text` and its closing tag enclose.
/// `None` when the user wrote it: nothing closes it, or it is within a line and
/// not spelled like the tags of tools, but like HTML.
fn tagged(text: &str, starts_line: bool) -> Option<usize> {
    let tag = &text[1..];
    let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let name = &tag[..tag.find(|c| !is_name(c))?];
    if name.is_empty() || !starts_line && !name.contains(['_', '-']) {
        return None;
    }
    // `</pasted_content id="1">` closes the one with that id: what was pasted
    // can hold such a tag as well.
    let whole = &tag[..tag.find('>')?];
    let closing = whole
        .contains(" id=")
        .then(|| text.find(&format!("</{whole}>")))
        .flatten()
        .or_else(|| text.find(&format!("</{name}")))?;
    Some(closing + text[closing..].find('>')? + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(prompt: &str) -> Option<String> {
        Prompt::new(prompt).map(|p| p.question().to_string())
    }

    #[test]
    fn only_the_users_own_words_count() {
        let pasted = "<pasted_content id=\"a1\">\nhow does login work\n</pasted_content id=\"a1\">\nwhy does this fail in the session store?";
        assert_eq!(
            question(pasted).as_deref(),
            Some("why does this fail in the session store?")
        );
        assert_eq!(
            question("fix the session store\n```\nTypeError: login\n```\nplease").as_deref(),
            Some("fix the session store\n\nplease")
        );
        assert_eq!(
            question("> how does login work\nno, the session store").as_deref(),
            Some("no, the session store")
        );
        // Within a line, with other fences and tags than its own in it.
        for pasted in [
            "I get this: ```\nlogin failed\n``` in the session store",
            "I get this:\n~~~\nlogin ``` failed\n~~~\nin the session store",
            "I get this:\n  ```js\n  login()\n  ```\nin the session store",
            "I get this: ```login``` in the session store\n```\nlogin\n```",
            "I get this: <pasted_content id=\"1\">login</pasted_content id=\"1\"> in the session store",
            "I get this: <pasted_content id=\"1\">\n</pasted_content>\nlogin\n</pasted_content id=\"1\"> in the session store",
            "I get this:\n> login failed\n  > again\nin the session store",
        ] {
            let question = question(pasted).unwrap();
            let words: Vec<&str> = question.split_whitespace().collect();
            assert_eq!(words.join(" "), "I get this: in the session store", "{pasted}");
        }
        // Something else wrote all of it.
        assert_eq!(
            question("<task-notification>\n<status>done</status>\n</task-notification>"),
            None
        );
        // A tag that nothing closes is part of the question, and so is HTML.
        for own in [
            "<Button> ignores the disabled prop",
            "why is <b>Save</b> still there when a > b and `x`",
        ] {
            assert_eq!(question(own).as_deref(), Some(own));
        }
    }

    #[test]
    fn a_large_paste_is_read_in_no_time() {
        let started = std::time::Instant::now();
        for line in [
            "<br>\n",
            "a > b `c` ",
            "<a<a",
            "``",
            "<div id=\"x\">",
            "x\n",
        ] {
            let paste = line.repeat(50_000);
            assert_eq!(question(&format!("why {paste}")), None);
            let fenced = format!("why does the session expire?\n~~~\n{paste}\n~~~");
            assert_eq!(
                question(&fenced).unwrap().trim(),
                "why does the session expire?"
            );
        }
        // Unoptimized, on a busy machine. A second pass for every tag would
        // take minutes.
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    }

    #[test]
    fn commands_and_small_talk_are_no_questions() {
        for prompt in [
            "",
            "  \n",
            "/review 12",
            "/plugin:deploy staging",
            "!ls -la",
            "yes",
            "what do you mean?",
            "warum?",
            "ja bitte",
            "weiter",
        ] {
            assert_eq!(question(prompt), None, "{prompt:?}");
        }
        assert_eq!(question(&"session ".repeat(300)), None, "too long");
        assert!(question("/src/session.rs panics on logout").is_some());
        // One word is enough when it is a name, or how it works is asked.
        for prompt in [
            "SessionStore",
            "session.ts",
            "who calls `login`",
            "explain sessions",
            "How does login work?",
            "wie funktioniert der Login",
        ] {
            assert!(question(prompt).is_some(), "{prompt:?}");
        }
        for prompt in [
            "make it work",
            "how do I make this work",
            "I don't understand your answer",
            "das verstehe ich nicht ganz",
        ] {
            assert_eq!(question(prompt), None, "{prompt:?}");
        }
    }

    #[test]
    fn a_prompt_is_about_what_the_index_says_in_one_place() {
        let fit = |share, words, in_one_file| Fit {
            share,
            words,
            in_one_file,
            ..Fit::default()
        };
        let prompt = Prompt::new("why did the session stop").unwrap();
        assert!(prompt.is_about(fit(0.6, 2, 0.6)));
        assert!(!prompt.is_about(fit(0.3, 2, 0.6)));
        // Scattered over the project, the words meet by chance.
        assert!(!prompt.is_about(fit(0.6, 2, 0.4)));
        // So does one word, unless it is all that was asked and a name.
        assert!(!prompt.is_about(fit(1.0, 1, 0.6)));
        for asks_how in ["how does caching work?", "Erkläre das Caching"] {
            let prompt = Prompt::new(asks_how).unwrap();
            assert!(prompt.is_about(fit(0.9, 1, 0.6)), "{asks_how}");
            assert!(!prompt.is_about(fit(0.7, 1, 0.6)), "{asks_how}");
        }
    }

    #[test]
    fn a_name_or_rare_words_are_enough_wherever_they_are() {
        let prompt = Prompt::new("why did the session stop").unwrap();
        let named = Fit {
            named: true,
            ..Fit::default()
        };
        assert!(prompt.is_about(named));
        let evidence = |evidence| Fit {
            evidence,
            ..Fit::default()
        };
        assert!(prompt.is_about(evidence(4.5)));
        assert!(!prompt.is_about(evidence(3.5)));
    }
}
