//! Labelled prompts to a coding agent (#218): `real-repos/prompts.json`.
//!
//! Each was typed, or could have been, in one of the pinned repositories
//! ([`super::real_repos`]) and says whether it asks about that repository's
//! code. How they were written: `real-repos/README.md`.

use anyhow::{Context, Result};
use serde::Deserialize;

use super::real_repos::Split;

/// One prompt.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelledPrompt {
    /// The half it belongs to.
    pub split: Split,
    /// Name of the repository it was typed in.
    pub repo: String,
    /// `en` or `de`.
    pub lang: String,
    /// Whether doing what it asks needs the repository's source, and it says
    /// enough to find it.
    pub about_code: bool,
    /// The text.
    pub prompt: String,
    /// The labeller's reason.
    #[serde(default)]
    pub why: Option<String>,
}

/// All of them, in the order of the file.
pub fn prompts() -> Result<Vec<LabelledPrompt>> {
    serde_json::from_str(include_str!("../../real-repos/prompts.json"))
        .context("real-repos/prompts.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::corpus::{fixtures_root, Corpus};
    use crate::eval::real_repos::RealRepoSet;
    use myceliums_core::explore::{Explorer, Prompt};
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn every_repository_and_language_has_the_same_part_in_a_split() {
        let prompts = prompts().unwrap();
        let repos: BTreeSet<String> = RealRepoSet::load()
            .unwrap()
            .repos
            .into_iter()
            .map(|pin| pin.name)
            .collect();
        let mut cells: BTreeMap<(Split, &str, &str), [usize; 2]> = BTreeMap::new();
        for p in &prompts {
            assert!(repos.contains(&p.repo), "{}", p.repo);
            assert!(!p.prompt.trim().is_empty());
            let cell = cells.entry((p.split, &p.repo, &p.lang)).or_default();
            cell[usize::from(p.about_code)] += 1;
        }
        assert_eq!(
            cells.len(),
            2 * repos.len() * 2,
            "split, repository, language"
        );
        let mut of_split: BTreeMap<Split, [usize; 2]> = BTreeMap::new();
        for ((split, repo, lang), cell) in &cells {
            assert!(cell[0] > 0 && cell[1] > 0);
            assert_eq!(
                of_split.entry(*split).or_insert(*cell),
                cell,
                "{repo} {lang}"
            );
        }
        let texts: BTreeSet<&str> = prompts.iter().map(|p| p.prompt.as_str()).collect();
        assert_eq!(texts.len(), prompts.len(), "no prompt twice");
    }

    /// `prompt-eval` measures the hook on the repositories the prompts were
    /// typed in. The fixtures are in every checkout, and none of the prompts is
    /// about them.
    #[test]
    fn only_prompts_about_the_fixtures_get_source_from_them() {
        let corpus = Corpus::load(&fixtures_root().unwrap()).unwrap();
        let explorer = Explorer::new(corpus.symbols(), &[]);
        let gets_source = |prompt: &str| {
            Prompt::new(prompt).is_some_and(|p| p.is_about(explorer.fit(p.question())))
        };
        let wrong: Vec<String> = prompts()
            .unwrap()
            .into_iter()
            .map(|p| p.prompt)
            .filter(|prompt| gets_source(prompt))
            .collect();
        assert!(wrong.is_empty(), "{wrong:?}");
        // Most fixtures are one program in several languages, which is in no
        // one place. The server is there once.
        for prompt in [
            "why does createUser throw without a name?",
            "warum wirft createUser einen Fehler ohne Namen?",
            "welche Datei startet den Server?",
            "erkläre den Server",
        ] {
            assert!(gets_source(prompt), "{prompt}");
        }
    }

    /// The index decides about them; the text alone must not.
    #[test]
    fn no_prompt_about_code_is_dropped_before_the_index_is_asked() {
        for p in prompts().unwrap().iter().filter(|p| p.about_code) {
            assert!(Prompt::new(&p.prompt).is_some(), "{}", p.prompt);
        }
    }
}
