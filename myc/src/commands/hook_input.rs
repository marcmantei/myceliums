//! What the Claude Code hooks of `myc` that answer an event share: the event
//! on stdin, the time they may take, and a way to say why they stayed silent.
//!
//! A hook must never get in the way: Claude Code waits for it, and an exit
//! code of 2 blocks what the hook was asked about. So every failure ends with
//! no output and exit code 0.

use std::io::Read as _;
use std::path::PathBuf;
use std::time::Duration;

/// Environment variable that sets how long a hook may take, in milliseconds.
const DEADLINE_ENV: &str = "MYC_HOOK_DEADLINE_MS";

/// Environment variable that makes a hook say on stderr why it stayed
/// silent. Claude Code does not show a hook's stderr to the model on exit 0.
const DEBUG_ENV: &str = "MYC_HOOK_DEBUG";

/// Input larger than this is not an event we care about.
const MAX_INPUT_BYTES: u64 = 1 << 20;

/// The JSON on stdin; `None` when it cannot be read.
pub(crate) fn read_stdin() -> Option<String> {
    let mut input = String::new();
    std::io::stdin()
        .take(MAX_INPUT_BYTES)
        .read_to_string(&mut input)
        .ok()?;
    Some(input)
}

/// How long the hook may take: `default` unless the environment says
/// otherwise.
pub(crate) fn deadline(default: Duration) -> Duration {
    std::env::var(DEADLINE_ENV)
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(default, Duration::from_millis)
}

/// The project, when the input names no working directory.
pub(crate) fn fallback_cwd() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_PROJECT_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
}

/// Says why `hook` stays silent, to someone who asked for it.
pub(crate) fn explain_silence(hook: &str, reason: &str) {
    if std::env::var_os(DEBUG_ENV).is_some_and(|v| !v.is_empty() && v != "0") {
        eprintln!("myc {hook}: silent: {reason}");
    }
}
