"""Report of a run over questions as a user types them (#218).

Two comparisons, each with a rule registered in ``evals/agent/README.md`` before the first session:

* **the setup**, over all questions: ``C`` (MCP server, routing block, hooks) against ``none``;
* **the prompt hook**, over the questions it answers with source: ``C`` against ``C-no-prompt-hook``. On the other
  questions the two are the same setup, so the arm without the hook does not run there.

A question is one pair; the mean counts where an arm ran it twice. Quality is the share of the labelled symbols an answer names (``grading.names_symbol``).
Like :mod:`aeval.report`, the output is a deterministic function of the committed files.
"""

from __future__ import annotations

import json
from collections import defaultdict
from statistics import mean

from . import config
from .report import _fmt, _fmt_diff, _fmt_ratio
from .stats import PairedCI, paired_bootstrap

# Rule 1: how much lower the share of named symbols may be, at the lower end of its interval.
SETUP_MARGIN = 0.10
# Rule 2: the same, for the measured difference itself.
HOOK_MARGIN = 0.05

NAMED = "named"
COST = "cost_usd"
METRICS = [
    # key, label, format, per-session value
    (NAMED, "Labelled symbols named", "pct", lambda r: r["recall"]),
    ("any", "Answers that name at least one", "pct", lambda r: 1.0 if r["tp"] else 0.0),
    (COST, "Cost (USD, CLI estimate)", "usd", lambda r: r["cost_usd"] or 0.0),
    ("total_input_tokens", "Input tokens (incl. cache)", "int", lambda r: r["total_input_tokens"]),
    ("output_tokens", "Output tokens", "int", lambda r: r["output_tokens"]),
    ("api_calls", "Model calls", "f1", lambda r: r["api_calls"]),
    ("tool_calls", "Tool calls", "f1", lambda r: r["tool_calls"]),
    ("wall_s", "Wall time (s)", "f1", lambda r: r["wall_s"]),
]
SHARES = (NAMED, "any")


def compare(sessions: dict[tuple, list[dict]], questions: list[str], arm: str, other: str,
            n_resamples: int) -> dict[str, PairedCI]:
    """``sessions`` holds the repetitions per question and arm."""
    def pairs(value):
        return [tuple(mean(value(r) for r in sessions[q, a]) for a in (arm, other)) for q in questions]
    return {key: paired_bootstrap(pairs(value), n_resamples) for key, _, _, value in METRICS}


def setup_verdict(pairs: dict[str, PairedCI]) -> str:
    """Rule 1."""
    if pairs[COST].ratio_lo > 1:
        return "costs more"
    if pairs[COST].ratio_hi < 1 and pairs[NAMED].diff_lo > -SETUP_MARGIN:
        return "pays off"
    return "undecided"


def hook_verdict(pairs: dict[str, PairedCI]) -> str:
    """Rule 2."""
    keeps = pairs[NAMED].diff_mean >= -HOOK_MARGIN and pairs[COST].ratio_mean <= 1
    return "on by default" if keeps else "only on request"


def _table(pairs: dict[str, PairedCI], arm: str, other: str, more: dict[str, PairedCI] | None = None) -> list[str]:
    """One row per metric; ``more`` holds a third arm as the first of its pairs."""
    head = [other, *(["`none`"] if more else []), arm, "difference or ratio [95 % interval]"]
    lines = ["| Mean per question | " + " | ".join(head) + " |", "|---|" + "---:|" * len(head)]
    for key, label, kind, _ in METRICS:
        ci = pairs[key]
        if key in SHARES:
            effect = f"{_fmt_diff(ci.diff_mean, kind)} [{_fmt_diff(ci.diff_lo, kind)}, {_fmt_diff(ci.diff_hi, kind)}]"
        else:
            effect = f"{_fmt_ratio(ci.ratio_mean)} [{_fmt_ratio(ci.ratio_lo)}, {_fmt_ratio(ci.ratio_hi)}]"
        cells = [_fmt(ci.b_mean, kind), *([_fmt(more[key].a_mean, kind)] if more else []), _fmt(ci.a_mean, kind), effect]
        lines.append(f"| {label} | " + " | ".join(cells) + " |")
    return lines


def render(label: str, n_resamples: int = 10_000) -> tuple[str, dict]:
    res_dir = config.RESULTS_DIR / label
    meta = config.load_json(res_dir / "meta.json")
    tasks = config.load_json(res_dir / "tasks_snapshot.json")
    rows = [json.loads(x) for x in (res_dir / "results.jsonl").read_text().splitlines() if x.strip()]
    return report(label, meta, tasks, rows, n_resamples)


def report(label: str, meta: dict, tasks: list[dict], rows: list[dict], n_resamples: int = 10_000) -> tuple[str, dict]:
    sessions = defaultdict(list)
    for r in sorted(rows, key=lambda r: r["rep"]):
        sessions[r["task_id"], r["condition"]].append(r)
    questions = [t["id"] for t in tasks]
    answered = [q for q in questions if (q, "C-no-prompt-hook") in sessions]
    silent = [q for q in answered if not all(r["hook_prompt_answers"] for r in sessions[q, "C"])]
    if silent:
        raise SystemExit(f"{label}: the hook was silent on questions the plan says it answers: {silent}")
    setup = compare(sessions, questions, "C", "none", n_resamples)
    hook = compare(sessions, answered, "C", "C-no-prompt-hook", n_resamples)
    without = compare(sessions, answered, "none", "C-no-prompt-hook", n_resamples)
    total = sum(r["cost_usd"] or 0.0 for r in rows)
    unfinished = [r["run_id"] for r in rows if r["status"] != "ok"]
    summary = {
        "setup": {"verdict": setup_verdict(setup), "pairs": {k: ci.as_dict() for k, ci in setup.items()}},
        "hook": {"verdict": hook_verdict(hook), "questions": answered,
                 "pairs": {k: ci.as_dict() for k, ci in hook.items()}},
        "sessions": len(rows), "unfinished": unfinished, "cost_usd": round(total, 4),
    }
    lines = [
        f"# Questions about code: `{label}`", "",
        "Written by `agent_eval.py report`; do not edit. What the arms and the two rules are: "
        "[evals/agent/README.md](../../README.md#questions-about-code-and-the-prompt-hook-218).", "",
        f"- {meta['date']}, `{meta['model']}`, effort {meta['effort']}, Claude Code {meta['claude_version']}, "
        f"{meta['myc_version']} at `{meta['myc_commit']}`",
        f"- {len(questions)} questions, {len(rows)} sessions, USD {total:.2f} in total (CLI estimate); "
        f"{len(unfinished)} ended without an answer" + (f": {', '.join(unfinished)}" if unfinished else ""),
        *(f"- {note}" for note in meta.get("notes") or []), "",
        "## The setup, over all questions", "",
        *_table(setup, "`C`", "`none`"), "",
        f"**Rule 1: {setup_verdict(setup)}.**", "",
        f"## The prompt hook, over the {len(answered)} questions it answers with source", "",
        *_table(hook, "`C`", "`C` without the hook", without), "",
        f"**Rule 2: {hook_verdict(hook)}.** The last column compares `C` with `C` without the hook.", "",
        "## Every question", "",
        "Labelled symbols named, cost in USD and model calls, per session.", "",
        "| Question | Repository | `none` | `C` | `C` without the hook |", "|---|---|---:|---:|---:|",
    ]
    for t in tasks:
        cells = []
        for arm in ("none", "C", "C-no-prompt-hook"):
            ran = sessions.get((t["id"], arm), [])
            cells.append("; ".join(f"{r['tp']}/{r['n_gold']} · {r['cost_usd'] or 0:.3f} · {r['api_calls']}" for r in ran)
                         or "–")
        lines.append(f"| {t['question']} | {t['repo']} | " + " | ".join(cells) + " |")
    return "\n".join(lines) + "\n", summary
