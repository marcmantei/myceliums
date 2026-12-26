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
//! The thresholds were chosen with `prompt-eval` on the development half of
//! the labelled prompts (`crates/myceliums-benchmarks/real-repos/prompts.json`).

use super::fit::Fit;
use super::question::Question;

/// One symbol must say this share of the prompt's words.
const MIN_SHARE: f64 = 0.4;
/// And at least so many of them: one word in common is chance, unless the
/// prompt asks for little more than that word.
const MIN_WORDS: usize = 2;
/// A longer text is a task description or was pasted, not a question.
const MAX_CHARS: usize = 2_000;
/// Words of a prompt that asks how something works.
const ASKS_HOW: &[&str] = &[
    "describe",
    "explain",
    "understand",
    "work",
    "works",
    "beschreib",
    "beschreibe",
    "erklär",
    "erkläre",
    "erklären",
    "funktionieren",
    "funktioniert",
    "verstehe",
    "verstehen",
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
        let question = Question::new(&prompt.words);
        let best = Fit {
            named: !question.identifiers.is_empty() || !question.files.is_empty(),
            share: if question.only_asks { 0.0 } else { 1.0 },
            words: question.terms.len(),
        };
        prompt.is_about(best).then_some(prompt)
    }

    /// The words, as a question for [`Explorer`](super::Explorer).
    pub fn question(&self) -> &str {
        &self.words
    }

    /// Whether it asks about the code of an index that fits it like this.
    pub fn is_about(&self, fit: Fit) -> bool {
        fit.named || fit.share >= MIN_SHARE && (fit.words >= MIN_WORDS || self.asks_how())
    }

    fn asks_how(&self) -> bool {
        self.words
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| ASKS_HOW.contains(&word.to_lowercase().as_str()))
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

/// `prompt` without the blocks and quotes the user did not write.
fn own_words(prompt: &str) -> String {
    let mut own = String::new();
    let mut rest = prompt;
    while !rest.is_empty() {
        if let Some(end) = foreign_block(rest) {
            rest = &rest[end..];
            continue;
        }
        let end = rest.find('\n').map_or(rest.len(), |at| at + 1);
        let (line, after) = rest.split_at(end);
        if !line.trim_start().starts_with('>') {
            own.push_str(line);
        }
        rest = after;
    }
    own
}

/// The end of the block at the start of `text`: from a tag to its closing tag
/// (`<pasted_content id="1">`, `<task-notification>`), or a code fence.
/// `None` when there is none, or a tag that nothing closes: the user wrote it.
fn foreign_block(text: &str) -> Option<usize> {
    let block = text.trim_start();
    let start = text.len() - block.len();
    let end = if let Some(code) = block.strip_prefix("```") {
        code.find("\n```")
            .map_or(block.len(), |at| at + "```\n```".len())
    } else {
        let tag = block.strip_prefix('<')?;
        let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
        let name = &tag[..tag.find(|c| !is_name(c))?];
        if name.is_empty() {
            return None;
        }
        let closing = block.find(&format!("</{name}"))?;
        closing + block[closing..].find('>')? + 1
    };
    Some(start + end)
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
        // Something else wrote all of it.
        assert_eq!(
            question("<task-notification>\n<status>done</status>\n</task-notification>"),
            None
        );
        // A tag that nothing closes is part of the question.
        assert_eq!(
            question("<Button> ignores the disabled prop").as_deref(),
            Some("<Button> ignores the disabled prop")
        );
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
        for prompt in ["SessionStore", "session.ts", "explain sessions"] {
            assert!(question(prompt).is_some(), "{prompt:?}");
        }
    }

    #[test]
    fn a_prompt_is_about_what_the_index_says() {
        let fit = |named, share, words| Fit {
            named,
            share,
            words,
        };
        let prompt = Prompt::new("why did the session stop").unwrap();
        assert!(prompt.is_about(fit(false, 0.6, 2)));
        assert!(prompt.is_about(fit(true, 0.0, 0)));
        assert!(!prompt.is_about(fit(false, 0.3, 2)));
        // One word in common is chance, or all that was asked.
        assert!(!prompt.is_about(fit(false, 0.7, 1)));
        for asks_how in ["how does caching work?", "Erkläre das Caching"] {
            let prompt = Prompt::new(asks_how).unwrap();
            assert!(prompt.is_about(fit(false, 0.7, 1)), "{asks_how}");
        }
    }
}
