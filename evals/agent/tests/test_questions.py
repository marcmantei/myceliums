"""#218: questions as a user types them, the arm without the prompt hook, and the two registered rules."""

import json
import sys
import tempfile
import unittest
from collections import Counter
from pathlib import Path
from unittest import mock

EVAL_DIR = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(EVAL_DIR), str(EVAL_DIR / "groundtruth")]

import code_questions  # noqa: E402
from aeval import config  # noqa: E402
from aeval.grading import grade, names_symbol  # noqa: E402
from aeval.report_questions import report  # noqa: E402
from aeval.runner import RunConfig, Runner, WorkItem, build_prompt, hook_stats  # noqa: E402

TASKS_FILE = EVAL_DIR / "tasks" / "tasks-questions.json"
TASKS = config.load_json(TASKS_FILE)["tasks"]


class Questions(unittest.TestCase):
    def test_the_task_file_is_what_the_rule_selects(self):
        self.assertEqual(code_questions.tasks(), config.load_json(TASKS_FILE))
        self.assertEqual(len(code_questions.held_out(config.load_json(code_questions.QUERIES)["queries"])), 72)

    def test_the_prompt_is_the_question_alone(self):
        self.assertEqual(build_prompt(TASKS[0], {}), TASKS[0]["question"])
        with self.assertRaises(ValueError):
            build_prompt(TASKS[0], {}, budget_turns=4)

    def test_the_arm_without_the_hook_runs_only_where_the_hook_answers(self):
        answered = {t["id"] for t in TASKS[:12]}
        with mock.patch.object(code_questions.config, "load_tasks", return_value=TASKS), \
                mock.patch.object(code_questions.config, "load_repos", return_value=Counter()), \
                mock.patch.object(code_questions, "is_answered", lambda t, *_: t["id"] in answered):
            plan = code_questions.plan("myc")
        blocks, again = {}, {}
        for s in plan["sessions"]:
            (blocks if s["rep"] == 1 else again).setdefault(s["task"], []).append(s["condition"])
        self.assertEqual(len(blocks), 25)
        for task, arms in blocks.items():
            self.assertEqual("C-no-prompt-hook" in arms, task in answered)
        first = Counter(arms[0] for arms in blocks.values() if len(arms) == 3)
        self.assertEqual(set(first.values()), {4})
        # The second round is only for what the hook changes.
        self.assertEqual(set(again), answered)
        self.assertEqual({tuple(sorted(arms)) for arms in again.values()}, {("C", "C-no-prompt-hook")})
        self.assertEqual(Counter(arms[0] for arms in again.values()), {"C": 6, "C-no-prompt-hook": 6})


class NamedSymbols(unittest.TestCase):
    def test_a_compound_name_counts_anywhere(self):
        self.assertTrue(names_symbol("Session.get_adapter picks it", "Session.get_adapter"))
        self.assertTrue(names_symbol("see (c *Context) ClientIP()", "Context.ClientIP"))
        self.assertFalse(names_symbol("get_adapters picks it", "Session.get_adapter"))

    def test_a_plain_word_counts_only_as_code(self):
        self.assertTrue(names_symbol("the `text` property", "Response.text"))
        self.assertTrue(names_symbol("then Response.text decodes", "Response.text"))
        self.assertTrue(names_symbol("reset() clears the fields", "Context.reset"))
        self.assertTrue(names_symbol("`this.#dispatch(...)`", "Hono.#dispatch"))
        self.assertFalse(names_symbol("the text of the response", "Response.text"))
        self.assertTrue(names_symbol("the Hono constructor sets it", "Hono.constructor"))

    def test_an_explanation_is_graded_by_the_share_it_names(self):
        task = {"answer_kind": "explanation", "repo": "gin", "gold": [{"name": "Engine.ServeHTTP"}, {"name": "Context.reset"}]}
        g = grade(task, "`ServeHTTP` takes a Context from the pool")
        self.assertEqual((g.recall, g.matched, g.missed), (0.5, ["Engine.ServeHTTP"], ["Context.reset"]))
        self.assertEqual(grade(task, None).recall, 0.0)


class PromptHook(unittest.TestCase):
    def test_only_its_own_arm_goes_without_it(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for arm in ("C", "C-no-prompt-hook"):
                work, bin_dir, out = root / arm / "work", root / arm / "bin", root / arm / "out"
                for d in (work / ".claude" / "rules", bin_dir, out):
                    d.mkdir(parents=True)
                (work / ".claude" / "rules" / "myceliums.md").write_text("<!-- BEGIN myceliums -->")
                (work / ".claude" / "settings.json").write_text("{}")
                myc = bin_dir / "myc"
                myc.write_text('#!/bin/sh\necho "$@"\n')
                myc.chmod(0o755)
                runner = Runner(RunConfig(label="unit"), [], {})
                runner._setup_claude(WorkItem({"id": "t", "repo": "r"}, arm, 1), work, bin_dir, {}, out)
                asked = (out / "setup-claude.txt").read_text()
                self.assertEqual("--no-prompt-hook" in asked, arm == "C-no-prompt-hook")

    def test_its_answers_are_counted(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "hook-prompt-1.out").write_text("{}")
            (Path(tmp) / "hook-prompt-2.out").write_text("")
            stats = hook_stats(Path(tmp))
        self.assertEqual((stats["hook_prompt_calls"], stats["hook_prompt_answers"]), (2, 1))


class CostLimit(unittest.TestCase):
    def test_every_session_of_the_run_counts(self):
        runner = Runner(RunConfig(label="unit", max_cost_usd=1.0), [], {})
        with tempfile.TemporaryDirectory() as tmp:
            runner.results_path = Path(tmp) / "results.jsonl"
            self.assertEqual(runner.spent_usd(), 0.0)
            for cost in (0.25, None, 0.5):
                runner._append(runner.results_path, {"cost_usd": cost})
            self.assertEqual(runner.spent_usd(), 0.75)


def _session(task: str, arm: str, named: int, cost: float, rep: int = 1) -> dict:
    return {"run_id": f"{task}__{arm}__r{rep}", "task_id": task, "condition": arm, "rep": rep, "status": "ok",
            "tp": named, "n_gold": 2,
            "recall": named / 2, "cost_usd": cost, "total_input_tokens": 1000, "output_tokens": 100, "api_calls": 3,
            "tool_calls": 2, "wall_s": 9.0, "hook_prompt_answers": 1 if arm == "C" else 0}


class Rules(unittest.TestCase):
    META = {"date": "2026-12-26", "model": "m", "effort": "medium", "claude_version": "1", "myc_version": "myc 0",
            "myc_commit": "abc", "notes": []}

    def verdicts(self, none, setup, without_hook):
        """Every question the same: (named of 2, cost) per arm."""
        questions = [f"q{i}" for i in range(6)]
        rows = [_session(q, arm, *values) for q in questions
                for arm, values in (("none", none), ("C", setup), ("C-no-prompt-hook", without_hook))]
        tasks = [{"id": q, "repo": "gin", "question": q} for q in questions]
        text, summary = report("unit", self.META, tasks, rows, n_resamples=50)
        self.assertIn(f"Rule 1: {summary['setup']['verdict']}.", text)
        return summary["setup"]["verdict"], summary["hook"]["verdict"]

    def test_cheaper_and_as_good(self):
        self.assertEqual(self.verdicts((1, 0.10), (2, 0.05), (2, 0.06)), ("pays off", "on by default"))

    def test_cheaper_but_worse_is_undecided(self):
        self.assertEqual(self.verdicts((2, 0.10), (1, 0.05), (2, 0.06)), ("undecided", "only on request"))

    def test_dearer(self):
        self.assertEqual(self.verdicts((2, 0.10), (2, 0.12), (2, 0.11)), ("costs more", "only on request"))

    def test_the_mean_counts_where_an_arm_ran_twice(self):
        tasks = [{"id": f"q{i}", "repo": "gin", "question": "q"} for i in range(4)]
        rows = [_session(t["id"], arm, 1, 0.1) for t in tasks for arm in ("none", "C", "C-no-prompt-hook")]
        rows += [_session(t["id"], "C", 2, 0.3, rep=2) for t in tasks]
        text, summary = report("unit", self.META, tasks, rows, n_resamples=50)
        pairs = summary["setup"]["pairs"]
        self.assertAlmostEqual(pairs["named"]["a_mean"], 0.75)
        self.assertAlmostEqual(pairs["cost_usd"]["a_mean"], 0.2)
        self.assertIn("1/2 · 0.100 · 3; 2/2 · 0.300 · 3", text)

    def test_a_silent_hook_does_not_pass_as_an_answer(self):
        rows = [_session("q", arm, 1, 0.1) for arm in ("none", "C", "C-no-prompt-hook")]
        rows[1]["hook_prompt_answers"] = 0
        with self.assertRaises(SystemExit):
            report("unit", self.META, [{"id": "q", "repo": "gin", "question": "q"}], rows, n_resamples=10)


if __name__ == "__main__":
    unittest.main()
