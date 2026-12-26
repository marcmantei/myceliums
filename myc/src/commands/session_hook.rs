//! `myc session --yes`: the Claude Code SessionStart hook (#152).
//!
//! Output contract, per the Claude Code hooks reference
//! <https://code.claude.com/docs/en/hooks#sessionstart> (checked 2026-11-20):
//!
//! * stdout carries exactly one JSON object and nothing else. Claude Code adds
//!   `hookSpecificOutput.additionalContext` (with `hookEventName:
//!   "SessionStart"`) to the model's context before the first prompt, and shows
//!   `systemMessage` to the user only. Plain-text stdout would also reach the
//!   model, so no analysis output may ever land on the hook's stdout.
//! * The context line is paid for in every session, so it is one line of at
//!   most [`CONTEXT_BUDGET_CHARS`] characters (about 60 tokens): repo id, index
//!   state ([`myceliums_core::Freshness`]),
//!   and the core tools for structural questions. The docs ask for facts, not
//!   imperative "system" instructions, which can trip prompt-injection
//!   defences.
//! * The human status line goes to `systemMessage` (the user sees it in the
//!   transcript) and to stderr (for a run by hand; the installed hook sends
//!   stderr to /dev/null, and Claude never sees stderr from a hook that exits 0).
//! * It never fails the session: every error becomes a status line without
//!   context, and the process exits 0.
//!
//! Runtime: Claude Code waits for SessionStart hooks before the first model
//! response ("hooks block Claude's execution until they complete",
//! <https://code.claude.com/docs/en/hooks#run-hooks-in-the-background>), so the
//! hook never analyzes in the foreground. It reads the registry and runs the
//! cache check: a walk over the project's files and one `git rev-parse HEAD`
//! (bounded to 1.5 s by the core). A missing or stale index is rebuilt by a
//! detached `myc analyze --automatic` (its own session via `setsid`, stdout and
//! stderr appended to `<data dir>/logs/session-<repo id>.log`), and the hook
//! returns at once with a context line that says so. The first question would
//! bring a stale index up to date, too (#184); this way it seldom has to wait.
//! Like a question, the hook leaves an index alone whose vectors would all have
//! to be made again.
//! `myc analyze` takes the #98 analysis lock itself; when the lock is already
//! held (MCP `analyze`, another session, a manual run) the hook starts nothing
//! and reports that a re-index is running.

use std::io::Write as _;
use std::path::Path;

use anyhow::{Context as _, Result};
use myceliums_core::analyzer;
use myceliums_core::cache::{self, CacheDecision, DEFAULT_MAX_AGE_MINUTES};
use myceliums_core::{keeps_vectors, lock, Freshness, NewWorktree};
use myceliums_storage::RepoRegistry;
use serde_json::{json, Value};

use crate::commands::analyze::{check_session_safeguards, enforce_strict_embeddings};
use crate::commands::detached_analysis;
use crate::repo::{data_dir, registry_path};

/// Upper bound for the model-facing context line (~60 tokens).
pub(crate) const CONTEXT_BUDGET_CHARS: usize = 280;

/// What one hook run reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HookReport {
    /// One line for the user (`systemMessage`, stderr).
    pub status: String,
    /// One line for the model (`additionalContext`); `None` on errors and
    /// skips.
    pub context: Option<String>,
}

impl HookReport {
    fn status_only(status: String) -> Self {
        Self {
            status,
            context: None,
        }
    }
}

/// The JSON object the hook prints on stdout.
pub(crate) fn hook_json(report: &HookReport) -> Value {
    let mut out = json!({ "systemMessage": report.status });
    if let Some(context) = &report.context {
        out["hookSpecificOutput"] = json!({
            "hookEventName": "SessionStart",
            "additionalContext": context,
        });
    }
    out
}

/// Prints the report: JSON on stdout, the status on stderr. Write errors (a
/// closed pipe) are ignored: the hook must not fail.
pub(crate) fn emit(report: &HookReport) {
    let _ = writeln!(std::io::stderr(), "{}", report.status);
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{}", hook_json(report));
    let _ = stdout.flush();
}

/// The index as the session sees it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum IndexState<'a> {
    /// Current per the cache check.
    Fresh(&'a Freshness),
    /// Stale; this hook started a background re-index.
    Refreshing,
    /// Stale; a re-index holding the analysis lock is already running.
    RefreshRunning,
    /// Stale until someone asks for an analysis, which has to make every vector
    /// again: another embedder is configured, or another version made them.
    NeedsNewVectors,
    /// No index; this hook started a background build.
    Building {
        /// Whether the background run skips embeddings.
        skips_embeddings: bool,
    },
    /// No index; a build holding the analysis lock is already running.
    BuildRunning,
}

/// The model-facing line. `tools_hint` adds the core tools (off when AI
/// instructions were declined in the setup wizard).
pub(crate) fn context_line(repo_id: &str, state: IndexState<'_>, tools_hint: bool) -> String {
    let mut line = match state {
        IndexState::Fresh(f) => {
            let line = f.line("the first question brings it up to date");
            format!("myceliums code graph of repo {repo_id} (index: {line}).")
        }
        IndexState::Refreshing => format!(
            "myceliums graph of repo {repo_id}: stale, re-indexing in the background; results \
             may lag until done."
        ),
        IndexState::RefreshRunning => format!(
            "myceliums code graph of repo {repo_id}: index stale, re-index already running; \
             results may be outdated until done."
        ),
        IndexState::NeedsNewVectors => format!(
            "myceliums code graph of repo {repo_id}: stale until `myc analyze` runs, which embeds \
             every symbol again (embedder or version changed)."
        ),
        IndexState::Building { skips_embeddings } => format!(
            "myceliums: no index of repo {repo_id} yet, building in the background; graph tools \
             answer once done{}.",
            if skips_embeddings {
                ", without embeddings until a full `myc analyze`"
            } else {
                ""
            }
        ),
        IndexState::BuildRunning => format!(
            "myceliums: no index of repo {repo_id} yet, a build is already running; the graph \
             tools answer once it is done."
        ),
    };
    if tools_hint {
        line.push_str(
            " MCP tools for code questions: explore_code, find_callers, impact_of_change, search_code.",
        );
    }
    // A very long repository name must not blow the per-session budget.
    if line.len() > CONTEXT_BUDGET_CHARS {
        let mut end = CONTEXT_BUDGET_CHARS - '\u{2026}'.len_utf8();
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
        line.push('\u{2026}');
    }
    line
}

/// The tools sentence is left out only when the user said no to AI
/// instructions in the setup wizard; `myc setup-claude` alone leaves
/// `instructions_enabled` at its default (false) without asking.
fn tools_hint() -> bool {
    let setup = myceliums_core::GlobalConfig::load(&data_dir())
        .unwrap_or_default()
        .setup;
    setup.instructions_enabled || !setup.completed
}

/// Runs the hook. Never returns an error: failures become the status line.
pub(crate) async fn run(path: &Path, strict_embeddings: bool, no_git_check: bool) -> HookReport {
    let name = std::fs::canonicalize(path)
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| path.display().to_string());
    match run_inner(path, &name, strict_embeddings, no_git_check).await {
        Ok(report) => report,
        Err(e) => HookReport::status_only(format!("[myceliums] {name} error | {e:#}")),
    }
}

async fn run_inner(
    path: &Path,
    name: &str,
    strict_embeddings: bool,
    no_git_check: bool,
) -> Result<HookReport> {
    let abs_path = std::fs::canonicalize(path)
        .with_context(|| format!("path does not exist: {}", path.display()))?;
    if let Err(e) = check_session_safeguards(&abs_path, no_git_check) {
        return Ok(HookReport::status_only(format!(
            "[myceliums] {name} skipped | {e}"
        )));
    }
    let repo_id = analyzer::repo_id_from_path(&abs_path);
    RepoRegistry::validate_repo_id(&repo_id)?;

    let registry = RepoRegistry::load(&registry_path())?;
    let indexed = match registry.get(&repo_id) {
        Some(info) => match cache::check_cache(info, &data_dir(), DEFAULT_MAX_AGE_MINUTES).await {
            CacheDecision::UseCached { freshness, .. } => {
                // A fresh cache must not launder a partial index into a
                // "ready" report when strict coverage was demanded.
                if strict_embeddings {
                    let db_path = RepoRegistry::repo_db_path(&data_dir(), &repo_id);
                    enforce_strict_embeddings(&db_path, &repo_id).await?;
                }
                return Ok(HookReport {
                    status: format!(
                        "[myceliums] {name} ready | {} files \u{00b7} {} symbols",
                        info.file_count, info.symbol_count
                    ),
                    context: Some(context_line(
                        &repo_id,
                        IndexState::Fresh(&freshness),
                        tools_hint(),
                    )),
                });
            }
            CacheDecision::ReanalyzeNeeded { .. } => {
                if !strict_embeddings && !keeps_vectors(info, &data_dir()).await {
                    let state = IndexState::NeedsNewVectors;
                    return Ok(HookReport {
                        status: format!(
                            "[myceliums] {name} stale | embedder or version changed: run `myc \
                             analyze` to embed every symbol again"
                        ),
                        context: Some(context_line(&repo_id, state, tools_hint())),
                    });
                }
                true
            }
        },
        None => {
            if super::session::count_source_files(&abs_path) == 0 {
                return Ok(HookReport::status_only(format!(
                    "[myceliums] {name} skipped | no supported files found"
                )));
            }
            false
        }
    };

    let data = data_dir();
    if analysis_running(&data, &repo_id) {
        let (state, what) = if indexed {
            (IndexState::RefreshRunning, "re-index already running")
        } else {
            (IndexState::BuildRunning, "index build already running")
        };
        return Ok(HookReport {
            status: format!("[myceliums] {name} {what}"),
            context: Some(context_line(&repo_id, state, tools_hint())),
        });
    }

    let log = data.join("logs").join(format!("session-{repo_id}.log"));
    detached_analysis::start(&abs_path, strict_embeddings, no_git_check, &log)?;
    let (state, what) = if indexed {
        (
            IndexState::Refreshing,
            "stale, re-indexing in the background",
        )
    } else {
        // A new worktree gets the vectors of the other checkout (#184).
        let is_new_worktree =
            || NewWorktree::around(&registry, &abs_path).is_some_and(|new| new.project == abs_path);
        (
            IndexState::Building {
                skips_embeddings: !strict_embeddings && !is_new_worktree(),
            },
            "no index yet, building in the background",
        )
    };
    Ok(HookReport {
        status: format!("[myceliums] {name} {what} (log: {})", log.display()),
        context: Some(context_line(&repo_id, state, tools_hint())),
    })
}

/// Whether a live process holds the #98 analysis lock of `repo_id`.
fn analysis_running(data: &Path, repo_id: &str) -> bool {
    std::fs::read_to_string(lock::lock_path(data, repo_id))
        .ok()
        .and_then(|content| lock::parse_lock_pid(&content))
        .is_some_and(lock::is_process_alive)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myceliums_core::FreshnessState;

    #[test]
    fn json_carries_context_for_the_model_and_status_for_the_user() {
        let report = HookReport {
            status: "[myceliums] p ready | 3 files \u{00b7} 9 symbols".into(),
            context: Some("ctx".into()),
        };
        let v = hook_json(&report);
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
        assert_eq!(v["hookSpecificOutput"]["additionalContext"], "ctx");
        assert_eq!(v["systemMessage"], report.status);
        assert_eq!(v.as_object().unwrap().len(), 2);

        let v = hook_json(&HookReport::status_only("[myceliums] p skipped".into()));
        assert!(v.get("hookSpecificOutput").is_none());
        assert_eq!(v["systemMessage"], "[myceliums] p skipped");
    }

    #[test]
    fn context_lines_are_one_budgeted_line_in_every_state() {
        let freshness = |analyzed: Option<&str>, head: Option<&str>, changed| Freshness {
            analyzed_at: "2026-11-20T10:00:00Z".into(),
            analyzed_commit: analyzed.map(str::to_string),
            head_commit: head.map(str::to_string),
            changed_files: changed,
            state: match changed {
                Some(_) => FreshnessState::Current,
                None => FreshnessState::Unknown,
            },
        };
        let moved = freshness(
            Some("0123456789abcdef0123456789abcdef01234567"),
            Some("fedcba9876543210fedcba9876543210fedcba98"),
            Some(0),
        );
        let current = freshness(Some("abcdef0123"), Some("abcdef0123"), Some(0));
        let unknown = freshness(None, None, None);
        let repo = "a-rather-long-repository-name-1a2b3c4d";
        let states = [
            IndexState::Fresh(&moved),
            IndexState::Fresh(&current),
            IndexState::Fresh(&unknown),
            IndexState::Refreshing,
            IndexState::RefreshRunning,
            IndexState::NeedsNewVectors,
            IndexState::Building {
                skips_embeddings: true,
            },
            IndexState::Building {
                skips_embeddings: false,
            },
            IndexState::BuildRunning,
        ];
        for state in states {
            let line = context_line(repo, state, true);
            assert!(!line.contains('\n'), "{line}");
            assert!(
                line.len() <= CONTEXT_BUDGET_CHARS,
                "{} chars: {line}",
                line.len()
            );
            assert!(line.contains(repo), "{line}");
            assert!(!line.ends_with('\u{2026}'), "truncated: {line}");
            for tool in [
                "explore_code",
                "find_callers",
                "impact_of_change",
                "search_code",
            ] {
                assert!(line.contains(tool), "{line}");
            }
        }
        let line = |s| context_line(repo, s, true);
        assert!(line(IndexState::Fresh(&current)).contains("abcdef0 = HEAD"));
        assert!(line(IndexState::Fresh(&moved)).contains("HEAD is now fedcba9"));
        let building = |skips_embeddings| IndexState::Building { skips_embeddings };
        assert!(line(IndexState::Refreshing).contains("re-indexing in the background"));
        assert!(line(building(true)).contains("without embeddings until a full `myc analyze`"));
        assert!(!line(building(false)).contains("embeddings"));
        assert!(line(IndexState::RefreshRunning).contains("already running"));
        assert!(line(building(true)).contains("building in the background"));
        assert!(line(IndexState::BuildRunning).contains("already running"));
        assert!(!context_line(repo, IndexState::Refreshing, false).contains("find_callers"));
        let huge = "x".repeat(400);
        assert_eq!(
            context_line(&huge, IndexState::Fresh(&current), true).len(),
            CONTEXT_BUDGET_CHARS
        );
    }
}
