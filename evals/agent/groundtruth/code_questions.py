#!/usr/bin/env python3
"""The questions of the #218 run, and the order of its sessions.

    python3 evals/agent/groundtruth/code_questions.py tasks > evals/agent/tasks/tasks-questions.json
    python3 evals/agent/groundtruth/code_questions.py plan --myc <myc> > evals/agent/groundtruth/questions_plan_218.json

``tasks`` takes the questions from the labelled queries of the retrieval benchmark
(``crates/myceliums-benchmarks/real-repos/queries.json``): every query of the held-out split that is worded as a
question. Nothing is chosen by hand, and the labels, the symbols to read first for an answer, are older than the
tool and the hook the run is about.

``plan`` asks the hook about every question, with the index the sessions use. The arm without the hook runs only on
the questions the hook answers: on the others it is the same setup as ``C``. Each question is one block of sessions;
the arms take turns in being first. A second round repeats the two arms that differ in the hook, as those questions
are few.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import random
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from aeval import config  # noqa: E402

QUERIES = config.EVAL_DIR.parents[1] / "crates" / "myceliums-benchmarks" / "real-repos" / "queries.json"
QUESTION_WORDS = ("how", "what", "when", "where", "which", "why")
# As RealRepoSet::split in crates/myceliums-benchmarks/src/eval/real_repos.rs.
DEV_FRACTION = 0.6
SPLIT_SALT = "myceliums-#95-split-v1"
SEED = 218


def held_out(queries: list[dict]) -> set[str]:
    """The ids of the held-out split."""
    strata = defaultdict(list)
    for q in queries:
        digest = hashlib.sha256(f"{SPLIT_SALT}\0{q['id']}".encode()).hexdigest()
        strata[q["repo"], q["intent"]].append((digest, q["id"]))
    return {qid for members in strata.values() for _, qid in sorted(members)[int(len(members) * DEV_FRACTION + 0.5):]}


def tasks() -> dict:
    data = config.load_json(QUERIES)
    held = held_out(data["queries"])
    asked = [q for q in data["queries"] if q["id"] in held and q["query"].split()[0] in QUESTION_WORDS]
    pinned = {r["name"]: r["commit"] for r in config.load_json(config.REPOS_FILE)["repos"]}
    repos = []
    for r in data["repos"]:
        if r["name"] in pinned:
            assert pinned[r["name"]] == r["commit"], r["name"]
            continue
        repos.append({"name": r["name"], "display_name": r["name"], "language": r["language"].lower(),
                      "language_name": r["language"], "url": r["url"], "ref": r["tag"], "commit": r["commit"]})
    return {
        "description": "Questions about code as a user types them (#218), answered in prose. Written by "
                       "groundtruth/code_questions.py: the held-out queries of the retrieval benchmark (#95) that are "
                       "worded as questions. The gold symbols are its labels, what to read first for an answer; an "
                       "answer is graded by the share of them it names.",
        "repos": repos,
        "tasks": [{
            "id": q["id"], "repo": q["repo"], "type": "question", "answer_kind": "explanation",
            "question": q["query"] + "?",
            "gold": [{"name": s["symbol"],
                      "evidence": [{"file": s["file"], "contains": s["symbol"].rsplit(".", 1)[-1]}]}
                     for s in q["relevant"]],
            "rationale": q["rationale"], "verified_with": "the labels of real-repos/queries.json, checked in #164",
            "reviewed_by": q["reviewed_by"],
        } for q in asked],
    }


def is_answered(task: dict, repo: dict, myc: str) -> bool:
    """Whether ``myc hook-prompt`` adds source to the question, with the index of ``agent_eval.py index``."""
    home = config.cache_dir() / "index" / task["repo"] / "home"
    prompt = {"hook_event_name": "UserPromptSubmit", "cwd": str(config.work_root() / config.work_name(repo)),
              "prompt": task["question"]}
    env = {"HOME": str(home), "MYCELIUMS_DATA_DIR": str(home / ".myceliums"), "PATH": config.SYSTEM_PATH,
           "MYC_HOOK_DEADLINE_MS": "60000"}
    res = subprocess.run([myc, "hook-prompt"], input=json.dumps(prompt), env=env, capture_output=True, text=True,
                         check=True)
    return bool(res.stdout.strip())


def plan(myc: str) -> dict:
    questions, repos = config.load_tasks(), config.load_repos()
    answered = [t["id"] for t in questions if is_answered(t, repos[t["repo"]], myc)]
    rng = random.Random(SEED)
    blocks = [t["id"] for t in questions]
    rng.shuffle(blocks)
    sessions, turn = [], defaultdict(int)
    for task in blocks:
        arms = ["none", "C"] + (["C-no-prompt-hook"] if task in answered else [])
        first = turn[len(arms)] % len(arms)
        turn[len(arms)] += 1
        sessions += [{"task": task, "condition": arm, "rep": 1} for arm in arms[first:] + arms[:first]]
    for i, task in enumerate(t for t in blocks if t in answered):
        arms = ["C", "C-no-prompt-hook"]
        sessions += [{"task": task, "condition": arm, "rep": 2} for arm in (arms if i % 2 else reversed(arms))]
    return {"seed": SEED, "answered_by_the_hook": answered, "sessions": sessions}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("tasks")
    commands.add_parser("plan").add_argument("--myc", required=True)
    args = parser.parse_args()
    out = tasks() if args.command == "tasks" else plan(args.myc)
    print(json.dumps(out, indent=1, ensure_ascii=False))


if __name__ == "__main__":
    main()
