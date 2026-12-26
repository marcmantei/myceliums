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
from aeval.runner import RunConfig, Runner, Scheduler, StopRun, WorkItem, build_prompt, hook_stats  # noqa: E402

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
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.runner = Runner(RunConfig(label="unit", max_cost_usd=1.0), [], {})
        self.runner.results_path = Path(self.dir.name) / "results.jsonl"

    def _spend(self, **costs):
        self.runner._append(self.runner.results_path, {"total_input_tokens": 1000, "output_tokens": 10, **costs})

    def test_every_session_of_the_run_counts(self):
        self.assertEqual(self.runner.spent_usd(), 0.0)
        self._spend(cost_usd=0.25)
        # Out of time: no result event, but the calls in its transcript.
        self._spend(cost_usd=None, priced_cost_usd=0.5, total_input_tokens=0)
        self.assertEqual(self.runner.spent_usd(), 0.75)

    def test_a_run_that_is_started_again_begins_no_session_beyond_it(self):
        self._spend(cost_usd=1.0)
        item = WorkItem(TASKS[0], "C", 1)
        with mock.patch.object(self.runner, "_session") as session, self.assertRaises(StopRun):
            self.runner._run_item(item, Scheduler([item]))
        session.assert_not_called()


class CutOff(unittest.TestCase):
    """A session that a limit ended has given no answer."""

    def _summarise(self, *events, timed_out=False) -> dict:
        lines = [{"type": "assistant", "message": {"content": [{"type": "text", "text": "Next I read `ServeHTTP`."}]}}, *events]
        with tempfile.TemporaryDirectory() as tmp:
            transcript = Path(tmp) / "attempt1.jsonl"
            transcript.write_text("".join(json.dumps(x) + "\n" for x in lines))
            task = {"id": "t", "repo": "gin", "type": "question", "answer_kind": "explanation", "gold": [{"name": "Engine.ServeHTTP"}]}
            return Runner(RunConfig(label="unit"), [], {"gin": {}})._summarise(
                WorkItem(task, "none", 1), 1, transcript, 1.0, timed_out, 0)

    def test_what_it_said_last_does_not_count(self):
        turns = {"type": "result", "subtype": "error_max_turns", "is_error": True}
        for row, status in ((self._summarise(turns), "max_turns"), (self._summarise(timed_out=True), "timeout")):
            self.assertEqual((row["status"], row["answer"], row["tp"], row["final"]), (status, None, 0, True))

    def test_an_answer_counts(self):
        row = self._summarise({"type": "result", "subtype": "success", "result": "See `ServeHTTP`."})
        self.assertEqual((row["status"], row["tp"]), ("ok", 1))


def _session(task: str, arm: str, named: int, cost: float, rep: int = 1, of: int = 2) -> dict:
    return {"run_id": f"{task}__{arm}__r{rep}", "task_id": task, "condition": arm, "rep": rep, "status": "ok",
            "tp": named, "n_gold": of,
            "recall": round(named / of, 4), "cost_usd": cost, "total_input_tokens": 1000, "output_tokens": 100, "api_calls": 3,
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

    def test_no_rule_is_decided_while_sessions_are_missing(self):
        tasks = [{"id": f"q{i}", "repo": "gin", "question": "q"} for i in range(4)]
        rows = [_session(t["id"], arm, 1, 0.1) for t in tasks for arm in ("none", "C", "C-no-prompt-hook")]
        gone = [rows.pop(0)["run_id"], rows.pop(-1)["run_id"]]  # q0 without the setup, q3 in it but the hook
        text, summary = report("unit", {**self.META, "missing_sessions": gone}, tasks, rows, n_resamples=50)
        self.assertEqual({summary[x]["verdict"] for x in ("setup", "hook")}, {"not decided, sessions are missing"})
        self.assertEqual((summary["setup"]["questions"], summary["hook"]["questions"]), (3, ["q1", "q2"]))
        self.assertIn("2 planned sessions have no result: q0__none__r1, q3__C-no-prompt-hook__r1", text)

    def test_a_session_that_ran_out_of_time_cost_what_its_transcript_shows(self):
        tasks = [{"id": "q", "repo": "gin", "question": "q"}]
        rows = [_session("q", arm, 1, 0.1) for arm in ("none", "C", "C-no-prompt-hook")]
        rows[1].update(status="timeout", cost_usd=None, total_input_tokens=0, output_tokens=0,
                       priced_cost_usd=0.3, tokens_by_class={"cache_read": 5000})
        _, summary = report("unit", self.META, tasks, rows, n_resamples=10)
        pairs = summary["hook"]["pairs"]
        self.assertAlmostEqual(pairs["cost_usd"]["a_mean"], 0.3)
        self.assertAlmostEqual(pairs["total_input_tokens"]["a_mean"], 5000)
        self.assertEqual((summary["hook"]["verdict"], summary["cost_usd"]), ("only on request", 0.5))

    def test_five_points_less_are_within_the_margin(self):
        tasks = [{"id": f"q{i}", "repo": "gin", "question": "q"} for i in range(20)]
        for of in (3, 6, 7):
            # One question of 20 names all of its symbols without the hook and none with it.
            rows = [_session(t["id"], arm, 0 if t["id"] == "q0" and arm == "C" else of, 0.1, of=of)
                    for t in tasks for arm in ("none", "C", "C-no-prompt-hook")]
            _, summary = report("unit", self.META, tasks, rows, n_resamples=10)
            self.assertEqual(summary["hook"]["verdict"], "on by default", of)

    def test_a_silent_hook_does_not_pass_as_an_answer(self):
        rows = [_session("q", arm, 1, 0.1) for arm in ("none", "C", "C-no-prompt-hook")]
        rows[1]["hook_prompt_answers"] = 0
        with self.assertRaises(SystemExit):
            report("unit", self.META, [{"id": "q", "repo": "gin", "question": "q"}], rows, n_resamples=10)


if __name__ == "__main__":
    unittest.main()
