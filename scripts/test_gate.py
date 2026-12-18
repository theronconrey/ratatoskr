"""Self-tests for scripts/gate.py.

Each test builds a throwaway git repository with its own plan and drives the
gate through its command line, the way people and agents use it.

    python3 -m unittest discover -s scripts -p 'test_gate.py'

GATE_PY_UNDER_TEST points the tests at another copy of the gate.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

GATE = Path(os.environ.get("GATE_PY_UNDER_TEST") or Path(__file__).with_name("gate.py"))

BASIC_PLAN = """
[[milestone]]
id = "M0"
title = "Baseline"
status = "active"

[[goal]]
id = "G0.1"
milestone = "M0"
title = "File says ok"
outcome = "The file holds the word ok."
review = "none"
paths = ["file.txt"]

  [[goal.check]]
  id = "content"
  desc = "file holds ok"
  run = "grep -q ok file.txt"
"""

REVIEWED_PLAN = BASIC_PLAN.replace('review = "none"\n', "")

MANUAL_PLAN = BASIC_PLAN + """
  [[goal.check]]
  id = "seen"
  kind = "manual"
  desc = "a person looked at it"
"""


class Repo:
    def __init__(self, plan: str, content: str = "ok\n") -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Tester")
        self.git("config", "user.email", "tester@example.invalid")
        self.git("config", "commit.gpgsign", "false")
        self.write("file.txt", content)
        self.write("docs/roadmap/plan.toml", plan)
        self.commit("start")

    def close(self) -> None:
        self._tmp.cleanup()

    def git(self, *args: str) -> str:
        proc = subprocess.run(
            ["git", *args], cwd=self.root, capture_output=True, text=True, check=True
        )
        return proc.stdout.strip()

    def write(self, path: str, text: str) -> None:
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(textwrap.dedent(text).lstrip("\n"), encoding="utf-8")

    def commit(self, message: str) -> str:
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)
        return self.git("rev-parse", "HEAD")

    def gate(self, *args: str, actor: str = "implementer") -> subprocess.CompletedProcess:
        env = dict(os.environ, GATE_ACTOR=actor)
        return subprocess.run(
            [sys.executable, str(GATE), *args],
            cwd=self.root,
            capture_output=True,
            text=True,
            env=env,
        )

    def receipts(self, goal: str) -> list[dict]:
        path = self.root / "docs/roadmap/receipts" / f"{goal}.jsonl"
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]

    def state(self, goal: str) -> str:
        out = self.gate("show", goal).stdout
        return out.split("[", 1)[1].split("]", 1)[0]

    def findings(self, items: list) -> str:
        path = Path(self._tmp.name).parent / f"findings-{os.getpid()}-{id(items)}.json"
        path.write_text(json.dumps(items), encoding="utf-8")
        self._extra = getattr(self, "_extra", []) + [path]
        return str(path)


class GateTest(unittest.TestCase):
    def repo(self, plan: str, content: str = "ok\n") -> Repo:
        repo = Repo(plan, content)
        self.addCleanup(repo.close)
        self.addCleanup(lambda: [p.unlink(missing_ok=True) for p in getattr(repo, "_extra", [])])
        return repo

    def assertRefused(self, proc: subprocess.CompletedProcess, fragment: str) -> None:
        self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
        self.assertIn(fragment, proc.stderr)


class LintTests(GateTest):
    def test_valid_plan_passes(self):
        proc = self.repo(BASIC_PLAN).gate("lint")
        self.assertEqual(proc.returncode, 0, proc.stderr)

    def test_duplicate_goal_is_reported(self):
        plan = BASIC_PLAN + BASIC_PLAN.split("[[goal]]", 1)[1].join(["[[goal]]", ""])
        self.assertRefused(self.repo(plan).gate("lint"), "defined twice")

    def test_unknown_dependency_is_reported(self):
        plan = BASIC_PLAN.replace('review = "none"', 'review = "none"\ndepends = ["G9.9"]')
        self.assertRefused(self.repo(plan).gate("lint"), "unknown goal G9.9")

    def test_dependency_cycle_is_reported(self):
        second = BASIC_PLAN.split("[[goal]]", 1)[1].replace("G0.1", "G0.2")
        plan = BASIC_PLAN.replace('review = "none"', 'review = "none"\ndepends = ["G0.2"]')
        plan += "[[goal]]" + second.replace('review = "none"', 'review = "none"\ndepends = ["G0.1"]')
        self.assertRefused(self.repo(plan).gate("lint"), "dependency cycle")

    def test_cmd_check_needs_run(self):
        plan = BASIC_PLAN.replace('  run = "grep -q ok file.txt"\n', "")
        self.assertRefused(self.repo(plan).gate("lint"), "needs run")

    def test_untracked_path_is_reported(self):
        plan = BASIC_PLAN.replace('paths = ["file.txt"]', 'paths = ["missing.txt"]')
        self.assertRefused(self.repo(plan).gate("lint"), "matches no tracked file")

    def test_bad_expect_exit_is_reported(self):
        plan = BASIC_PLAN + '  expect_exit = "zero"\n'
        self.assertRefused(self.repo(plan).gate("lint"), "expect_exit must be an integer")

    def test_invalid_toml_is_a_clean_error(self):
        self.assertRefused(self.repo("[[goal]\n").gate("lint"), "not valid TOML")

    def test_other_commands_refuse_an_invalid_plan(self):
        plan = BASIC_PLAN.replace('paths = ["file.txt"]', 'paths = ["missing.txt"]')
        self.assertRefused(self.repo(plan).gate("status"), "the plan is invalid")

    def test_no_drafts_in_reports_goals_without_checks(self):
        draft = """
        [[goal]]
        id = "G0.2"
        milestone = "M0"
        title = "Later"
        outcome = "Something for later."
        """
        repo = self.repo(BASIC_PLAN + textwrap.dedent(draft))
        self.assertEqual(repo.gate("lint").returncode, 0)
        self.assertRefused(repo.gate("lint", "--no-drafts-in", "M0"), "still a draft")


class CheckTests(GateTest):
    def test_passing_check_makes_goal_ready_and_closable(self):
        repo = self.repo(BASIC_PLAN)
        self.assertEqual(repo.state("G0.1"), "todo")
        self.assertEqual(repo.gate("check", "G0.1").returncode, 0)
        receipt = repo.receipts("G0.1")[-1]
        self.assertTrue(receipt["pass"])
        self.assertEqual(receipt["sha"], repo.git("rev-parse", "HEAD"))
        self.assertEqual(receipt["actor"], "implementer")
        self.assertEqual(repo.state("G0.1"), "ready")
        self.assertEqual(repo.gate("close", "G0.1").returncode, 0)
        self.assertEqual(repo.state("G0.1"), "done")

    def test_failing_check_exits_one_and_blocks_close(self):
        repo = self.repo(BASIC_PLAN, content="nope\n")
        proc = repo.gate("check", "G0.1")
        self.assertEqual(proc.returncode, 1)
        self.assertFalse(repo.receipts("G0.1")[-1]["pass"])
        self.assertEqual(repo.state("G0.1"), "in-progress")
        self.assertRefused(repo.gate("close", "G0.1"), "check content failed")

    def test_expected_nonzero_exit_passes(self):
        plan = BASIC_PLAN.replace("grep -q ok file.txt", "grep -q absent file.txt")
        repo = self.repo(plan + "  expect_exit = 1\n")
        self.assertEqual(repo.gate("check", "G0.1").returncode, 0)

    def test_dirty_tree_is_refused(self):
        repo = self.repo(BASIC_PLAN)
        repo.write("file.txt", "ok\nmore\n")
        self.assertRefused(repo.gate("check", "G0.1"), "uncommitted changes")
        self.assertEqual(repo.receipts("G0.1"), [])

    def test_allow_dirty_runs_but_does_not_count(self):
        repo = self.repo(BASIC_PLAN)
        repo.write("file.txt", "ok\nmore\n")
        self.assertEqual(repo.gate("check", "G0.1", "--allow-dirty").returncode, 0)
        self.assertTrue(repo.receipts("G0.1")[-1]["dirty"])
        repo.commit("more")
        self.assertRefused(repo.gate("close", "G0.1"), "stale")

    def test_receipts_do_not_make_the_tree_dirty(self):
        repo = self.repo(BASIC_PLAN)
        self.assertEqual(repo.gate("check", "G0.1").returncode, 0)
        self.assertEqual(repo.gate("check", "G0.1").returncode, 0)
        self.assertEqual(len(repo.receipts("G0.1")), 2)

    def test_committing_receipts_keeps_them_fresh(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        repo.commit("receipts")
        self.assertEqual(repo.state("G0.1"), "ready")

    def test_changing_the_goals_paths_makes_the_run_stale(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        repo.write("file.txt", "ok\nchanged\n")
        repo.commit("change")
        self.assertEqual(repo.state("G0.1"), "stale")
        self.assertRefused(repo.gate("close", "G0.1"), "paths have changed")

    def test_changing_other_files_does_not_make_the_run_stale(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        repo.write("other.txt", "x\n")
        repo.commit("other")
        self.assertEqual(repo.state("G0.1"), "ready")

    def test_changing_a_check_makes_the_run_stale(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        repo.write("docs/roadmap/plan.toml", BASIC_PLAN.replace("grep -q ok", "grep -q o"))
        repo.commit("weaken check")
        self.assertRefused(repo.gate("close", "G0.1"), "added or changed")

    def test_rewritten_history_makes_the_run_stale(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        repo.git("commit", "-q", "--amend", "-m", "rewritten")
        self.assertRefused(repo.gate("close", "G0.1"), "does not descend")

    def test_timeout_fails_the_check(self):
        plan = BASIC_PLAN.replace("grep -q ok file.txt", "sleep 30") + "  timeout = 1\n"
        repo = self.repo(plan)
        proc = repo.gate("check", "G0.1")
        self.assertEqual(proc.returncode, 1)
        result = repo.receipts("G0.1")[-1]["checks"][0]
        self.assertTrue(result["timed_out"])
        self.assertFalse(result["pass"])

    def test_draft_goal_cannot_be_checked(self):
        draft = BASIC_PLAN.split("  [[goal.check]]", 1)[0]
        self.assertRefused(self.repo(draft).gate("check", "G0.1"), "is a draft")

    def test_unknown_goal_is_refused(self):
        self.assertRefused(self.repo(BASIC_PLAN).gate("check", "G7.7"), "no goal named G7.7")

    def test_close_twice_is_refused(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        repo.gate("close", "G0.1")
        self.assertRefused(repo.gate("close", "G0.1"), "already closed")

    def test_closed_goal_stays_done_when_its_paths_change_later(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        repo.gate("close", "G0.1")
        repo.write("file.txt", "ok\nlater\n")
        repo.commit("later work")
        self.assertEqual(repo.state("G0.1"), "done")


class ManualTests(GateTest):
    def test_manual_check_must_be_attested(self):
        repo = self.repo(MANUAL_PLAN)
        repo.gate("check", "G0.1")
        self.assertRefused(repo.gate("close", "G0.1"), "seen is not attested")
        proc = repo.gate("attest", "G0.1", "seen", "--evidence", "read it at 10:02", actor="owner")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(repo.gate("close", "G0.1").returncode, 0)

    def test_blank_evidence_is_refused(self):
        repo = self.repo(MANUAL_PLAN)
        self.assertRefused(repo.gate("attest", "G0.1", "seen", "--evidence", "  "), "evidence is required")

    def test_only_manual_checks_can_be_attested(self):
        repo = self.repo(MANUAL_PLAN)
        self.assertRefused(
            repo.gate("attest", "G0.1", "content", "--evidence", "x"), "no manual check named content"
        )

    def test_attestation_goes_stale_when_paths_change(self):
        repo = self.repo(MANUAL_PLAN)
        repo.gate("attest", "G0.1", "seen", "--evidence", "read it")
        repo.write("file.txt", "ok\nchanged\n")
        repo.commit("change")
        repo.gate("check", "G0.1")
        self.assertRefused(repo.gate("close", "G0.1"), "attestation of seen is stale")


class ReviewTests(GateTest):
    def reviewed(self) -> tuple[Repo, str]:
        repo = self.repo(REVIEWED_PLAN)
        base = repo.git("rev-parse", "HEAD")
        repo.write("file.txt", "ok\nwork\n")
        repo.commit("G0.1: work")
        self.assertEqual(repo.gate("check", "G0.1").returncode, 0)
        return repo, base

    def test_close_needs_a_review(self):
        repo, _ = self.reviewed()
        self.assertRefused(repo.gate("close", "G0.1"), "no review recorded")

    def test_independent_approval_allows_close(self):
        repo, base = self.reviewed()
        proc = repo.gate("review", "G0.1", "--base", base, "--verdict", "approve", actor="reviewer")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        receipt = repo.receipts("G0.1")[-1]
        self.assertEqual(receipt["base"], base)
        self.assertEqual(receipt["head"], repo.git("rev-parse", "HEAD"))
        self.assertEqual(repo.gate("close", "G0.1").returncode, 0)

    def test_the_implementer_cannot_review(self):
        repo, base = self.reviewed()
        proc = repo.gate("review", "G0.1", "--base", base, "--verdict", "approve", actor="  IMPLEMENTER ")
        self.assertRefused(proc, "cannot also review")

    def test_reviewer_who_later_runs_checks_blocks_close(self):
        repo, base = self.reviewed()
        repo.gate("review", "G0.1", "--base", base, "--verdict", "approve", actor="reviewer")
        repo.gate("check", "G0.1", actor="Reviewer")
        self.assertRefused(repo.gate("close", "G0.1"), "also ran this goal's checks")

    def test_changes_verdict_blocks_close(self):
        repo, base = self.reviewed()
        repo.gate("review", "G0.1", "--base", base, "--verdict", "changes", actor="reviewer")
        self.assertRefused(repo.gate("close", "G0.1"), "asks for changes")

    def test_empty_diff_is_refused(self):
        repo, _ = self.reviewed()
        proc = repo.gate("review", "G0.1", "--base", "HEAD", "--verdict", "approve", actor="reviewer")
        self.assertRefused(proc, "nothing to review")

    def test_base_must_be_an_ancestor(self):
        repo, _ = self.reviewed()
        repo.git("checkout", "-q", "--orphan", "side")
        repo.commit("unrelated")
        side = repo.git("rev-parse", "HEAD")
        repo.git("checkout", "-q", "main")
        proc = repo.gate("review", "G0.1", "--base", side, "--verdict", "approve", actor="reviewer")
        self.assertRefused(proc, "ancestor of HEAD")

    def test_approval_goes_stale_when_paths_change(self):
        repo, base = self.reviewed()
        repo.gate("review", "G0.1", "--base", base, "--verdict", "approve", actor="reviewer")
        repo.write("file.txt", "ok\nwork\nmore\n")
        repo.commit("G0.1: more")
        repo.gate("check", "G0.1")
        self.assertRefused(repo.gate("close", "G0.1"), "approving review is stale")

    def test_open_finding_blocks_approval(self):
        repo, base = self.reviewed()
        path = repo.findings(
            [{"id": "F1", "severity": "low", "resolution": "open", "summary": "typo"}]
        )
        proc = repo.gate(
            "review", "G0.1", "--base", base, "--verdict", "approve", "--findings", path, actor="reviewer"
        )
        self.assertRefused(proc, "still open")

    def test_high_finding_cannot_be_waived(self):
        repo, base = self.reviewed()
        path = repo.findings(
            [{"id": "F1", "severity": "high", "resolution": "waived", "summary": "x", "note": "fine"}]
        )
        proc = repo.gate(
            "review", "G0.1", "--base", base, "--verdict", "changes", "--findings", path, actor="reviewer"
        )
        self.assertRefused(proc, "must be fixed")

    def test_deferred_finding_needs_note_and_ref(self):
        repo, base = self.reviewed()
        path = repo.findings(
            [{"id": "F1", "severity": "low", "resolution": "deferred", "summary": "x", "note": "later"}]
        )
        proc = repo.gate(
            "review", "G0.1", "--base", base, "--verdict", "approve", "--findings", path, actor="reviewer"
        )
        self.assertRefused(proc, "deferred needs ref")

    def test_fixed_findings_are_stored_with_the_approval(self):
        repo, base = self.reviewed()
        items = [{"id": "F1", "severity": "medium", "resolution": "fixed", "summary": "x"}]
        proc = repo.gate(
            "review", "G0.1", "--base", base, "--verdict", "approve",
            "--findings", repo.findings(items), actor="reviewer",
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(repo.receipts("G0.1")[-1]["findings"], items)

    def test_goal_without_review_refuses_a_review(self):
        repo = self.repo(BASIC_PLAN)
        proc = repo.gate("review", "G0.1", "--base", "HEAD", "--verdict", "approve", actor="reviewer")
        self.assertRefused(proc, 'review = "none"')


class MilestoneTests(GateTest):
    TWO_GOALS = BASIC_PLAN + """
    [[goal]]
    id = "G0.2"
    milestone = "M0"
    title = "Second"
    outcome = "Still ok."
    review = "none"
    depends = ["G0.1"]
    paths = ["file.txt"]

      [[goal.check]]
      id = "content"
      desc = "file holds ok"
      run = "grep -q ok file.txt"
    """

    def two(self) -> Repo:
        return self.repo(textwrap.dedent(self.TWO_GOALS.replace("\n    ", "\n")))

    def test_dependency_blocks_close_and_next_skips_it(self):
        repo = self.two()
        self.assertEqual(repo.state("G0.2"), "blocked")
        repo.gate("check", "G0.2")
        self.assertRefused(repo.gate("close", "G0.2"), "depends on G0.1")
        self.assertIn("G0.1", repo.gate("next").stdout)

    def test_verify_passes_only_when_every_goal_is_closed(self):
        repo = self.two()
        proc = repo.gate("verify", "--milestone", "M0")
        self.assertEqual(proc.returncode, 1)
        self.assertIn("G0.1 is todo", proc.stdout)
        for goal in ("G0.1", "G0.2"):
            self.assertEqual(repo.gate("check", goal).returncode, 0)
            self.assertEqual(repo.gate("close", goal).returncode, 0)
        self.assertEqual(repo.gate("verify", "--milestone", "M0").returncode, 0)

    def test_verify_exclude_skips_a_goal(self):
        repo = self.two()
        repo.gate("check", "G0.1")
        repo.gate("close", "G0.1")
        self.assertEqual(repo.gate("verify", "--milestone", "M0").returncode, 1)
        self.assertEqual(repo.gate("verify", "--milestone", "M0", "--exclude", "G0.2").returncode, 0)

    def test_verify_reports_a_regression_in_a_closed_goal(self):
        repo = self.two()
        repo.gate("check", "G0.1")
        repo.gate("close", "G0.1")
        repo.write("file.txt", "nope\n")
        repo.commit("break it")
        self.assertEqual(repo.gate("check", "--milestone", "M0").returncode, 1)
        proc = repo.gate("verify", "--milestone", "M0", "--exclude", "G0.2")
        self.assertEqual(proc.returncode, 1)
        self.assertIn("latest check run failed", proc.stdout)

    def test_unknown_milestone_is_refused(self):
        self.assertRefused(self.two().gate("verify", "--milestone", "M9"), "not defined")

    def test_dropped_goal_does_not_block_verify(self):
        plan = BASIC_PLAN.replace('review = "none"', 'review = "none"\ndropped = "not needed"')
        repo = self.repo(plan)
        self.assertEqual(repo.gate("verify", "--milestone", "M0").returncode, 0)
        self.assertRefused(repo.gate("check", "G0.1"), "is dropped")


if __name__ == "__main__":
    unittest.main()
