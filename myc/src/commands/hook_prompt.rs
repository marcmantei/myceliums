//! `myc hook-prompt`: a Claude Code UserPromptSubmit hook that answers a
//! prompt about the project's code with the source it is about (#218).
//!
//! Claude Code runs the hook before the model sees a prompt. When the prompt
//! asks about code the project's index has ([`Prompt::is_about`]), the hook
//! prints what `myc explore` answers as `additionalContext`, so the agent
//! starts with the source instead of a search for it. Anything else gets
//! nothing: small talk, commands, pasted text, messages of other agents, a
//! project without an index, an answer that takes too long.
//!
//! Hook input and output follow the Claude Code hooks reference,
//! <https://code.claude.com/docs/en/hooks#userpromptsubmit> (checked
//! 2026-12-25):
//! * input: `hook_event_name`, `cwd` and `prompt`, in which pasted text sits
//!   between `<pasted_content id="…">` lines; the hook also runs for scheduled
//!   tasks and for messages of subagents and other sessions;
//! * output: `{"hookSpecificOutput": {"hookEventName": "UserPromptSubmit",
//!   "additionalContext": "..."}}` on stdout with exit 0. A text above 10,000
//!   characters would be replaced by the path of a file and a preview;
//! * exit code 2 would reject the prompt; the installed command cannot exit
//!   with it (`|| true`).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use myceliums_core::explore::{ExploreOptions, Explorer, Prompt, WorkingTree};
use myceliums_core::{Freshness, GraphService};
use myceliums_storage::RepoRegistry;
use serde_json::{json, Value};

use super::hook_input;

/// The hook gives up silently after this: Claude Code waits for it before
/// every prompt.
const DEADLINE: Duration = Duration::from_millis(1_500);

/// Claude Code moves a longer text into a file.
const MAX_CONTEXT_CHARS: usize = 10_000;

/// Size of the answer; the rest is for the sentence above it and its framing.
const ANSWER_CHARS: usize = 9_400;

/// The prompt and the project it was typed in.
fn prompt_from_input(input: &Value) -> Option<(Prompt, Option<PathBuf>)> {
    if input["hook_event_name"]
        .as_str()
        .is_some_and(|event| event != "UserPromptSubmit")
    {
        return None;
    }
    let prompt = Prompt::new(input["prompt"].as_str()?)?;
    Some((prompt, input["cwd"].as_str().map(PathBuf::from)))
}

/// Computes the hook's stdout for one stdin payload. `Err` means silent and
/// says why.
pub async fn respond(
    data_dir: &Path,
    stdin: &str,
    fallback_cwd: Option<PathBuf>,
) -> Result<String, String> {
    let input: Value =
        serde_json::from_str(stdin).map_err(|e| format!("input is not JSON: {e}"))?;
    let (prompt, cwd) =
        prompt_from_input(&input).ok_or("not a prompt that an index could answer")?;
    let cwd = cwd
        .or(fallback_cwd)
        .ok_or("no working directory in the input")?;
    let answer = answer(data_dir, &cwd, &prompt)
        .await
        .map_err(|e| format!("the index could not be read: {e:#}"))??;
    let output = json!({
        "hookSpecificOutput": {
            "hookEventName": "UserPromptSubmit",
            "additionalContext": answer,
        }
    });
    Ok(output.to_string())
}

/// The source `prompt` is about, from the index covering `cwd`. The inner
/// `Err` says why there is none.
async fn answer(
    data_dir: &Path,
    cwd: &Path,
    prompt: &Prompt,
) -> anyhow::Result<Result<String, String>> {
    let registry = RepoRegistry::load(&data_dir.join("repos.json"))?;
    let Some(info) = registry.find_containing(cwd) else {
        return Ok(Err(format!("no index covers {}", cwd.display())));
    };
    let service = GraphService::new(data_dir.to_path_buf());
    let graph = service.graph(&info.id).await?;
    let symbols = graph.symbols().await?;
    let relationships = graph.relationships().await?;
    let explorer = Explorer::new(&symbols, &relationships);
    let fit = explorer.fit(prompt.question());
    if !prompt.is_about(fit) {
        return Ok(Err(format!(
            "the index does not fit the prompt: one symbol says {} of its words ({:.0} % by weight, \
             evidence {:.1}), {:.0} % of the symbols that fit best are in one file",
            fit.words,
            fit.share * 100.0,
            fit.evidence,
            fit.in_one_file * 100.0
        )));
    }
    let answer = explorer.explore(
        prompt.question(),
        &[],
        &WorkingTree::around(Some(cwd), info, &symbols, &registry),
        &ExploreOptions::with_max_chars(ANSWER_CHARS),
    );
    if answer.files.is_empty() {
        return Ok(Err("nothing to quote".to_string()));
    }
    let files = graph.files().await?.shared();
    let freshness = Freshness::of(info, files, &graph.store()).await;
    let context = format!(
        "Source for this prompt from the myceliums code graph of {} (index: {}); `explore_code` \
         or `myc explore` answers further questions the same way.\n\n{}",
        info.name,
        freshness.line("they show the current state"),
        myceliums_mcp::framed_exploration(&answer)
    );
    let chars = context.chars().count();
    Ok(if chars < MAX_CONTEXT_CHARS {
        Ok(context)
    } else {
        Err(format!("the answer has {chars} characters"))
    })
}

/// `myc hook-prompt`: reads UserPromptSubmit JSON on stdin; prints the source
/// the prompt is about, or nothing. Always exits 0.
pub async fn cmd_hook_prompt() -> anyhow::Result<()> {
    // Reading and ranking an index is one long computation, which no timeout
    // of the runtime can interrupt: the process ends itself instead, unless
    // the answer is already being printed.
    static PRINTING: Mutex<()> = Mutex::new(());
    let deadline = hook_input::deadline(DEADLINE);
    std::thread::spawn(move || {
        std::thread::sleep(deadline);
        let _printing = PRINTING.lock().unwrap_or_else(PoisonError::into_inner);
        hook_input::explain_silence(
            "hook-prompt",
            &format!("took longer than {} ms", deadline.as_millis()),
        );
        std::process::exit(0)
    });
    let Some(input) = hook_input::read_stdin() else {
        return Ok(());
    };
    let response = respond(&crate::repo::data_dir(), &input, hook_input::fallback_cwd()).await;
    let _printing = PRINTING.lock().unwrap_or_else(PoisonError::into_inner);
    match response {
        Ok(output) => println!("{output}"),
        Err(reason) => hook_input::explain_silence("hook-prompt", &reason),
    }
    let _ = std::io::stdout().flush();
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(prompt: &str) -> Value {
        json!({
            "session_id": "s",
            "transcript_path": "/tmp/t.jsonl",
            "cwd": "/repo",
            "permission_mode": "default",
            "hook_event_name": "UserPromptSubmit",
            "prompt": prompt,
        })
    }

    #[test]
    fn a_prompt_comes_with_the_directory_it_was_typed_in() {
        let (prompt, cwd) =
            prompt_from_input(&input("how does the session store expire?")).unwrap();
        assert_eq!(prompt.question(), "how does the session store expire?");
        assert_eq!(cwd.as_deref(), Some(Path::new("/repo")));
        // Another event, no prompt, nothing to look up.
        let mut other = input("how does the session store expire?");
        other["hook_event_name"] = json!("PreToolUse");
        assert!(prompt_from_input(&other).is_none());
        assert!(prompt_from_input(&json!({"cwd": "/repo"})).is_none());
        assert!(prompt_from_input(&input("what do you mean?")).is_none());
    }

    #[tokio::test]
    async fn without_an_index_there_is_no_answer() {
        let data = tempfile::tempdir().unwrap();
        let silent = respond(
            data.path(),
            &input("how does login work?").to_string(),
            None,
        )
        .await
        .unwrap_err();
        assert!(silent.contains("no index covers /repo"), "{silent}");
        assert!(respond(data.path(), "not json", None).await.is_err());
    }
}
