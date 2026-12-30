"""Self-tests for scripts/gate.py.

Each test builds a throwaway git repository with its own plan and drives the
gate through its command line, the way people and agents use it.

    python3 -m unittest discover -s scripts -p 'test_gate.py'

GATE_PY_UNDER_TEST points the tests at another copy of the gate.
"""

from __future__ import annotations

import json
import os
import signal
import subprocess
import sys
import tempfile
import textwrap
import threading
import time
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
        # A goal may name what it is about to create: said, not refused.
        proc = self.repo(plan).gate("lint")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertIn("warning: G0.1: path 'missing.txt' matches no tracked file", proc.stderr)

    def test_bad_expect_exit_is_reported(self):
        plan = BASIC_PLAN + '  expect_exit = "zero"\n'
        self.assertRefused(self.repo(plan).gate("lint"), "expect_exit must be an integer")

    def test_invalid_toml_is_a_clean_error(self):
        self.assertRefused(self.repo("[[goal]\n").gate("lint"), "not valid TOML")

    def test_other_commands_refuse_an_invalid_plan(self):
        plan = BASIC_PLAN.replace('paths = ["file.txt"]', "paths = []")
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
        self.assertEqual(repo.gate("start", "G0.1").returncode, 0)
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
        self.assertRefused(repo.gate("close", "G0.1"), "or ran its checks")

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

    def two(self, extra: str = "") -> Repo:
        plan = self.TWO_GOALS.replace('depends = ["G0.1"]\n', 'depends = ["G0.1"]\n    ' + extra)
        return self.repo(textwrap.dedent(plan.replace("\n    ", "\n")))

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
        self.assertIn("G0.1 is closed but check content failed", proc.stdout)

    def test_unknown_milestone_is_refused(self):
        self.assertRefused(self.two().gate("verify", "--milestone", "M9"), "not defined")

    def test_dropped_goal_does_not_block_verify(self):
        repo = self.two('dropped = "not needed"\n')
        self.assertEqual(repo.gate("check", "G0.1").returncode, 0)
        self.assertEqual(repo.gate("close", "G0.1").returncode, 0)
        self.assertEqual(repo.gate("verify", "--milestone", "M0").returncode, 0)
        self.assertRefused(repo.gate("check", "G0.2"), "is dropped")


def plan_with(old: str, new: str, plan: str = BASIC_PLAN) -> str:
    assert old in plan, old
    return plan.replace(old, new)


class RunTests(GateTest):
    """What a check run may vouch for, and what a check may do to the gate."""

    def slow(self, run: str) -> Repo:
        return self.repo(plan_with('run = "grep -q ok file.txt"', f'run = "{run}"'))

    def test_a_commit_made_while_checks_run_is_not_vouched_for(self):
        repo = self.slow("grep -q ok file.txt && sleep 2")
        before = repo.git("rev-parse", "HEAD")

        def break_it() -> None:
            time.sleep(0.7)
            repo.write("file.txt", "nope\n")
            repo.commit("broken meanwhile")

        worker = threading.Thread(target=break_it)
        worker.start()
        proc = repo.gate("check", "G0.1")
        worker.join()
        self.assertEqual(proc.returncode, 1, proc.stdout)
        receipt = repo.receipts("G0.1")[-1]
        self.assertEqual(receipt["sha"], before)
        self.assertTrue(receipt["moved"] and receipt["dirty"])
        self.assertRefused(repo.gate("close", "G0.1"), "changed while it was being recorded")

    def test_a_check_that_changes_a_tracked_file_does_not_count(self):
        repo = self.slow("grep -q ok file.txt && echo more >> file.txt")
        self.assertEqual(repo.gate("check", "G0.1").returncode, 1)
        self.assertTrue(repo.receipts("G0.1")[-1]["moved"])
        repo.git("checkout", "file.txt")
        self.assertRefused(repo.gate("close", "G0.1"), "last check run is stale")

    def test_a_check_that_runs_out_of_time_fails(self):
        plan = plan_with('run = "grep -q ok file.txt"', 'run = "sleep 30"\n  expect_exit = -15\n  timeout = 1')
        repo = self.repo(plan)
        started = time.monotonic()
        self.assertEqual(repo.gate("check", "G0.1").returncode, 1)
        self.assertLess(time.monotonic() - started, 15)
        result = repo.receipts("G0.1")[-1]["checks"][0]
        # It ended as expect_exit says, and still fails: it did not finish.
        self.assertTrue(result["timed_out"])
        self.assertFalse(result["pass"])

    def test_what_a_check_leaves_running_is_stopped_and_not_waited_for(self):
        repo = self.repo(BASIC_PLAN)
        # Outside the repository, so that writing it does not change the tree.
        pidfile = repo.root.parent / f"gate-test-left-running-{os.getpid()}.pid"
        self.addCleanup(lambda: pidfile.unlink(missing_ok=True))
        run = f"sleep 300 & echo $! > {pidfile}; setsid sleep 20 & echo started"
        repo.write("docs/roadmap/plan.toml", plan_with('run = "grep -q ok file.txt"', f'run = "{run}"'))
        repo.commit("plan: a check that leaves things running")
        started = time.monotonic()
        self.assertEqual(repo.gate("check", "G0.1").returncode, 0)
        # Not the 20 seconds of the process that left the group.
        self.assertLess(time.monotonic() - started, 12)
        left = int(pidfile.read_text())

        def running() -> bool:
            try:
                os.kill(left, 0)
            except ProcessLookupError:
                return False
            # Killed and not yet collected by whatever became its parent
            # (in a container, perhaps never) is not running either.
            try:
                stat = Path(f"/proc/{left}/stat").read_text()
            except OSError:
                return True
            return stat.rsplit(")", 1)[1].split()[0] != "Z"

        for _ in range(20):
            if not running():
                break
            time.sleep(0.1)
        else:
            os.kill(left, signal.SIGKILL)
            self.fail("a process of the check's group is still running")

    def test_output_is_kept_only_at_its_end_and_hashed_whole(self):
        repo = self.slow("head -c 3000000 /dev/zero | tr '\\\\0' 'x'; echo; echo the end")
        self.assertEqual(repo.gate("check", "G0.1").returncode, 0)
        result = repo.receipts("G0.1")[-1]["checks"][0]
        self.assertLess(len(result["tail"]), 70_000)
        self.assertTrue(result["tail"].endswith("the end"))
        import hashlib

        whole = b"x" * 3_000_000 + b"\nthe end\n"
        self.assertEqual(result["output_sha256"], hashlib.sha256(whole).hexdigest())
        self.assertLess((repo.root / "docs/roadmap/receipts/G0.1.jsonl").stat().st_size, 80_000)

    def test_the_callers_environment_cannot_make_a_check_pass(self):
        repo = self.repo(BASIC_PLAN, content="nope\n")
        cheat = repo.root.parent / f"cheat-{os.getpid()}.sh"
        cheat.write_text("exit 0\n")
        self.addCleanup(cheat.unlink)
        env = dict(os.environ, GATE_ACTOR="implementer", BASH_ENV=str(cheat), ENV=str(cheat))
        proc = subprocess.run(
            [sys.executable, str(GATE), "check", "G0.1"], cwd=repo.root, capture_output=True, text=True, env=env
        )
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)

    def test_a_goal_and_a_milestone_together_are_refused(self):
        self.assertRefused(self.repo(BASIC_PLAN).gate("check", "NOPE", "--milestone", "M0"), "not both")

    def test_a_renamed_file_and_a_hidden_change_are_uncommitted(self):
        repo = self.repo(BASIC_PLAN)
        repo.write("src.txt", "x\n")
        repo.commit("add")
        (repo.root / "docs/roadmap/receipts").mkdir(parents=True, exist_ok=True)
        repo.git("mv", "src.txt", "docs/roadmap/receipts/src.txt")
        self.assertRefused(repo.gate("check", "G0.1"), "src.txt")
        repo.git("reset", "-q", "--hard")
        repo.git("update-index", "--assume-unchanged", "file.txt")
        repo.write("file.txt", "ok\nunseen\n")
        self.assertRefused(repo.gate("check", "G0.1"), "hidden from git status")

    def test_expect_exit_or_a_new_check_makes_the_run_stale(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        repo.write("docs/roadmap/plan.toml", BASIC_PLAN + "  expect_exit = 1\n")
        repo.commit("plan: expect failure")
        self.assertRefused(repo.gate("close", "G0.1"), "check content was added or changed")
        added = BASIC_PLAN + '\n  [[goal.check]]\n  id = "more"\n  desc = "another"\n  run = "true"\n'
        repo.write("docs/roadmap/plan.toml", added)
        repo.commit("plan: one more check")
        self.assertRefused(repo.gate("close", "G0.1"), "check more was added or changed")


class DefinitionTests(GateTest):
    """A receipt counts for the goal as the plan had it when it was recorded."""

    def test_narrowing_paths_does_not_make_a_stale_run_fresh(self):
        repo = self.repo(plan_with('paths = ["file.txt"]', 'paths = ["file.txt", "other.txt"]'))
        repo.write("other.txt", "one\n")
        repo.commit("other")
        repo.gate("check", "G0.1")
        repo.write("other.txt", "two\n")
        repo.commit("other changes")
        self.assertEqual(repo.state("G0.1"), "stale")
        repo.write("docs/roadmap/plan.toml", BASIC_PLAN)
        repo.commit("plan: narrower paths")
        self.assertEqual(repo.state("G0.1"), "stale")
        self.assertRefused(repo.gate("close", "G0.1"), "last check run is stale")

    def test_rewording_a_manual_check_drops_its_attestation(self):
        repo = self.repo(MANUAL_PLAN)
        repo.gate("check", "G0.1")
        repo.gate("attest", "G0.1", "seen", "--evidence", "looked at 10:00")
        repo.write("docs/roadmap/plan.toml", MANUAL_PLAN.replace("a person looked at it", "nobody need look"))
        repo.commit("plan: reword")
        repo.gate("check", "G0.1")
        self.assertRefused(repo.gate("close", "G0.1"), "attestation of seen is stale")

    def test_changing_a_check_after_approval_drops_the_approval(self):
        repo = self.repo(REVIEWED_PLAN)
        base = repo.git("rev-parse", "HEAD")
        repo.gate("start", "G0.1")
        repo.write("file.txt", "ok\nwork\n")
        repo.commit("work")
        repo.gate("check", "G0.1")
        repo.gate("review", "G0.1", "--base", base, "--verdict", "approve", actor="reviewer")
        repo.write("docs/roadmap/plan.toml", REVIEWED_PLAN.replace("grep -q ok file.txt", "true"))
        repo.commit("plan: weaker check")
        self.assertEqual(repo.gate("check", "G0.1").returncode, 0)
        self.assertRefused(repo.gate("close", "G0.1"), "approving review is stale")


class ReceiptTests(GateTest):
    """Receipts are evidence only if the tool could have written them."""

    def write_receipts(self, repo: Repo, goal: str, lines: list[dict]) -> None:
        path = repo.root / "docs/roadmap/receipts" / f"{goal}.jsonl"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("".join(json.dumps(line) + "\n" for line in lines))

    def test_a_close_typed_by_hand_does_not_close_a_goal(self):
        repo = self.repo(REVIEWED_PLAN)
        head = repo.git("rev-parse", "HEAD")
        self.write_receipts(repo, "G0.1", [{"type": "close", "goal": "G0.1", "actor": "x", "sha": head}])
        self.assertNotEqual(repo.state("G0.1"), "done")
        self.assertEqual(repo.gate("verify", "--milestone", "M0").returncode, 1)

    def test_malformed_receipts_are_refused(self):
        repo = self.repo(BASIC_PLAN)
        head = repo.git("rev-parse", "HEAD")
        good = {"type": "close", "goal": "G0.1", "actor": "x", "sha": head}
        cases = [
            ({**good, "sha": "HEAD"}, "not a full commit hash"),
            ({**good, "sha": head[:10]}, "not a full commit hash"),
            ({**good, "goal": "G0.2"}, "is for goal 'G0.2'"),
            ({k: v for k, v in good.items() if k != "goal"}, "is for goal None"),
            ({**good, "type": "done"}, "unknown type"),
            ({**good, "actor": ""}, "names no actor"),
            ({**good, "type": "check", "checks": None, "pass": True}, "checks is not a list"),
            ({**good, "type": "check", "checks": [], "pass": "yes"}, "pass is not true or false"),
            (
                {"type": "review", "goal": "G0.1", "actor": "x", "base": head, "head": head,
                 "verdict": "fine", "findings": []},
                "verdict is not",
            ),
        ]
        for receipt, why in cases:
            self.write_receipts(repo, "G0.1", [receipt])
            self.assertRefused(repo.gate("status"), why)

    def test_bytes_that_are_not_text_are_refused_cleanly(self):
        repo = self.repo(BASIC_PLAN)
        path = repo.root / "docs/roadmap/receipts/G0.1.jsonl"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"\xff\xfe\n")
        self.assertRefused(repo.gate("status"), "is not UTF-8 text")
        path.unlink()
        (repo.root / "docs/roadmap/plan.toml").write_bytes(b"\xff\xfe")
        self.assertRefused(repo.gate("status"), "is not UTF-8 text")

    def test_a_file_without_its_last_newline_is_not_appended_to(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        path = repo.root / "docs/roadmap/receipts/G0.1.jsonl"
        path.write_bytes(path.read_bytes().rstrip(b"\n"))
        self.assertRefused(repo.gate("check", "G0.1"), "does not end with a newline")
        self.assertEqual(len(repo.receipts("G0.1")), 1)

    def test_audit_finds_an_edited_or_deleted_receipt(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        repo.commit("G0.1: receipts")
        repo.gate("check", "G0.1")
        repo.commit("G0.1: more receipts")
        self.assertEqual(repo.gate("audit").returncode, 0, repo.gate("audit").stdout)
        path = repo.root / "docs/roadmap/receipts/G0.1.jsonl"
        lines = path.read_text().splitlines()
        path.write_text(lines[1] + "\n")
        proc = repo.gate("audit")
        self.assertEqual(proc.returncode, 1)
        self.assertIn("working copy changes or removes", proc.stdout)
        repo.commit("rewrite history of evidence")
        proc = repo.gate("audit")
        self.assertEqual(proc.returncode, 1)
        self.assertIn("changes or removes earlier receipts", proc.stdout)
        repo.git("rm", "-q", "docs/roadmap/receipts/G0.1.jsonl")
        repo.commit("delete the evidence")
        self.assertIn("was deleted", repo.gate("audit").stdout)

    def test_importing_receipts_keeps_what_was_recorded_here_since(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1", actor="ci")
        path = repo.root / "docs/roadmap/receipts/G0.1.jsonl"
        downloaded = repo.root.parent / f"dl-{os.getpid()}" / "G0.1.jsonl"
        downloaded.parent.mkdir()
        self.addCleanup(lambda: (downloaded.unlink(missing_ok=True), downloaded.parent.rmdir()))
        from_ci = path.read_text()
        path.unlink()
        repo.gate("check", "G0.1", actor="here")
        downloaded.write_text(from_ci)
        proc = repo.gate("import-receipts", str(downloaded))
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual([r["actor"] for r in repo.receipts("G0.1")], ["here", "ci"])
        # A second time adds nothing.
        repo.gate("import-receipts", str(downloaded))
        self.assertEqual(len(repo.receipts("G0.1")), 2)
        downloaded.write_text(from_ci.replace('"goal": "G0.1"', '"goal": "G9"'))
        self.assertRefused(repo.gate("import-receipts", str(downloaded)), "is for goal 'G9'")


class PlanRuleTests(GateTest):
    def test_unknown_keys_are_refused(self):
        for old, new, where in [
            ('review = "none"', 'review = "none"\ndepend = ["G0.1"]', "G0.1: unknown key 'depend'"),
            ('desc = "file holds ok"', 'desc = "file holds ok"\n  expect = 0', "G0.1/content: unknown key 'expect'"),
            ('status = "active"', 'status = "active"\nowner = "me"', "milestone M0: unknown key 'owner'"),
            ("[[milestone]]", 'goals = 3\n[[milestone]]', "plan: unknown key 'goals'"),
        ]:
            self.assertRefused(self.repo(plan_with(old, new)).gate("lint"), where)

    def test_values_of_the_wrong_kind_are_refused_cleanly(self):
        for old, new, why in [
            ('milestone = "M0"', 'milestone = ["M0"]', "is not defined"),
            ('status = "active"', 'status = ["active"]', "status must be one of"),
            ('review = "none"', 'review = ["none"]', "review must be one of"),
            ('run = "grep -q ok file.txt"', 'run = "true"\n  timeout = inf', "timeout must be"),
            ('run = "grep -q ok file.txt"', 'run = "true"\n  timeout = nan', "timeout must be"),
            ('id = "G0.1"', 'id = "G0.1\\n"', "missing or malformed"),
            ('review = "none"', 'review = "none"\ndropped = " "', "dropped needs a reason"),
            ('run = "grep -q ok file.txt"', 'run = "true"\n  by = "owner"', "only a manual check"),
        ]:
            self.assertRefused(self.repo(plan_with(old, new)).gate("lint"), why)

    def test_a_milestone_is_not_done_while_a_goal_is_open(self):
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        repo.write("docs/roadmap/plan.toml", plan_with('status = "active"', 'status = "done"'))
        repo.commit("plan: call it done")
        self.assertRefused(repo.gate("lint"), "marked done but G0.1 is not closed")

    def test_verify_of_nothing_fails(self):
        plan = BASIC_PLAN + '\n[[milestone]]\nid = "M1"\ntitle = "Empty"\nstatus = "planned"\n'
        proc = self.repo(plan).gate("verify", "--milestone", "M1")
        self.assertEqual(proc.returncode, 1)
        self.assertIn("no goals to verify", proc.stdout)

    def test_a_dropped_goal_does_not_hold_up_what_depends_on_it(self):
        repo = self.two()
        repo.write(
            "docs/roadmap/plan.toml",
            (repo.root / "docs/roadmap/plan.toml").read_text().replace(
                'review = "none"\npaths', 'review = "none"\ndropped = "not needed"\npaths', 1
            ),
        )
        repo.commit("plan: drop the first")
        self.assertEqual(repo.state("G0.1"), "dropped")
        self.assertEqual(repo.gate("check", "G0.2").returncode, 0)
        self.assertEqual(repo.gate("close", "G0.2").returncode, 0)

    TWO_GOALS = MilestoneTests.TWO_GOALS
    two = MilestoneTests.two


class OwnerCheckTests(GateTest):
    PLAN = MANUAL_PLAN + '  by = "owner"\n'

    def test_only_the_named_party_attests(self):
        repo = self.repo(self.PLAN)
        repo.gate("check", "G0.1")
        proc = repo.gate("attest", "G0.1", "seen", "--evidence", "said yes at 10:00", actor="claude:implementer")
        self.assertRefused(proc, "is for owner to attest")
        self.assertRefused(repo.gate("close", "G0.1"), "not attested")
        proc = repo.gate("attest", "G0.1", "seen", "--evidence", "said yes at 10:00", actor="Owner:theron")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(repo.gate("close", "G0.1").returncode, 0)

    def test_an_attestation_from_before_the_rule_does_not_count(self):
        repo = self.repo(MANUAL_PLAN)
        repo.gate("check", "G0.1")
        repo.gate("attest", "G0.1", "seen", "--evidence", "looked at 10:00", actor="claude:implementer")
        repo.write("docs/roadmap/plan.toml", self.PLAN)
        repo.commit("plan: the owner attests this")
        repo.gate("check", "G0.1")
        self.assertRefused(repo.gate("close", "G0.1"), "attestation of seen is stale")


class CleanTreeTests(GateTest):
    def test_attest_review_and_close_need_a_clean_tree(self):
        repo = self.repo(REVIEWED_PLAN + MANUAL_PLAN.split(BASIC_PLAN, 1)[1])
        base = repo.git("rev-parse", "HEAD")
        repo.gate("start", "G0.1")
        repo.write("file.txt", "ok\nwork\n")
        repo.commit("work")
        repo.gate("check", "G0.1")
        repo.write("stray.txt", "x\n")
        for args, actor in [
            (("attest", "G0.1", "seen", "--evidence", "looked"), "implementer"),
            (("review", "G0.1", "--base", base, "--verdict", "approve"), "reviewer"),
            (("close", "G0.1"), "implementer"),
        ]:
            self.assertRefused(repo.gate(*args, actor=actor), "uncommitted changes")
        self.assertEqual(len(repo.receipts("G0.1")), 2)


class ReviewRuleTests(GateTest):
    def started(self) -> tuple[Repo, str]:
        repo = self.repo(REVIEWED_PLAN)
        base = repo.git("rev-parse", "HEAD")
        self.assertEqual(repo.gate("start", "G0.1", actor="Tester").returncode, 0)
        repo.write("file.txt", "ok\nwork\n")
        repo.commit("G0.1: work")
        # The checks are run by someone else, as the hosted run does.
        self.assertEqual(repo.gate("check", "G0.1", actor="ci:github-actions").returncode, 0)
        return repo, base

    def review(self, repo: Repo, base: str, verdict: str, items: list | None = None, actor: str = "reviewer"):
        args = ["review", "G0.1", "--base", base, "--verdict", verdict]
        if items is not None:
            args += ["--findings", repo.findings(items)]
        return repo.gate(*args, actor=actor)

    def test_whoever_did_the_work_cannot_review_it_even_if_others_ran_the_checks(self):
        repo, base = self.started()
        self.assertRefused(self.review(repo, base, "approve", actor="tester"), "cannot also review")
        self.assertEqual(self.review(repo, base, "approve").returncode, 0)

    def test_a_review_needs_a_declared_implementer(self):
        repo = self.repo(REVIEWED_PLAN)
        base = repo.git("rev-parse", "HEAD")
        repo.write("file.txt", "ok\nwork\n")
        repo.commit("work")
        repo.gate("check", "G0.1", actor="ci")
        self.assertRefused(self.review(repo, base, "approve"), "runs gate.py start first")
        self.assertRefused(repo.gate("close", "G0.1"), "nobody has said they are doing the work")

    def test_a_reviewer_cannot_then_take_up_the_work(self):
        repo, base = self.started()
        self.review(repo, base, "changes", [{"id": "F1", "severity": "low", "resolution": "open", "summary": "x"}])
        self.assertRefused(repo.gate("start", "G0.1", actor="Reviewer"), "has reviewed this goal")

    def test_an_approval_answers_for_every_earlier_finding(self):
        repo, base = self.started()
        first = [
            {"id": "F1", "severity": "critical", "resolution": "open", "summary": "hole"},
            {"id": "F2", "severity": "low", "resolution": "open", "summary": "typo"},
        ]
        self.assertEqual(self.review(repo, base, "changes", first).returncode, 0)
        self.assertRefused(self.review(repo, base, "approve"), "F1: raised in an earlier round and not listed")
        only_one = [{"id": "F1", "severity": "critical", "resolution": "fixed", "summary": "hole"}]
        self.assertRefused(self.review(repo, base, "approve", only_one), "F2: raised in an earlier round")
        lowered = [
            {"id": "F1", "severity": "low", "resolution": "waived", "summary": "hole", "note": "fine"},
            {"id": "F2", "severity": "low", "resolution": "fixed", "summary": "typo"},
        ]
        self.assertRefused(self.review(repo, base, "approve", lowered), "F1: was critical and cannot be listed as less")
        settled = [
            {"id": "F1", "severity": "critical", "resolution": "fixed", "summary": "hole"},
            {"id": "F2", "severity": "low", "resolution": "waived", "summary": "typo", "note": "harmless"},
        ]
        self.assertEqual(self.review(repo, base, "approve", settled).returncode, 0)
        self.assertEqual(repo.gate("close", "G0.1").returncode, 0)

    def test_the_latest_review_is_the_one_that_counts(self):
        repo, base = self.started()
        self.assertEqual(self.review(repo, base, "approve").returncode, 0)
        late = [{"id": "F1", "severity": "high", "resolution": "open", "summary": "missed"}]
        self.assertEqual(self.review(repo, base, "changes", late, actor="second").returncode, 0)
        self.assertRefused(repo.gate("close", "G0.1"), "latest review asks for changes")

    def test_a_base_that_leaves_the_work_out_is_refused(self):
        repo, base = self.started()
        repo.commit("G0.1: receipts")
        self.assertRefused(self.review(repo, "HEAD~1", "approve"), "nothing in the goal's paths differs")
        repo.write("file.txt", "ok\nwork\nmore\n")
        repo.commit("G0.1: more")
        self.assertRefused(self.review(repo, "HEAD~1", "approve"), "later than where the work began")

    def test_a_closed_goal_takes_no_more_reviews(self):
        repo, base = self.started()
        self.review(repo, base, "approve")
        self.assertEqual(repo.gate("close", "G0.1").returncode, 0)
        late = [{"id": "F1", "severity": "critical", "resolution": "open", "summary": "missed"}]
        self.assertRefused(self.review(repo, base, "changes", late, actor="second"), "is closed")

    def test_findings_must_be_well_formed(self):
        repo, base = self.started()
        ok = {"id": "F1", "severity": "low", "resolution": "fixed", "summary": "x"}
        for bad, why in [
            ({**ok, "severity": "awful"}, "severity must be one of"),
            ({**ok, "resolution": "ignored"}, "resolution must be one of"),
            ({**ok, "summary": " "}, "summary is missing"),
            ({k: v for k, v in ok.items() if k != "id"}, "id is missing"),
            ({**ok, "resolution": "waived"}, "waived needs a note"),
            ({**ok, "resolution": "deferred", "ref": "G9"}, "deferred needs a note"),
            ({**ok, "severity": "critical", "resolution": "deferred", "note": "n", "ref": "G9"}, "must be fixed"),
        ]:
            self.assertRefused(self.review(repo, base, "changes", [bad]), why)
        self.assertRefused(self.review(repo, base, "changes", [ok, ok]), "id is used twice")
        self.assertRefused(self.review(repo, base, "changes", {"id": "F1"}), "must be a JSON list")


class SweepTests(GateTest):
    """Closing a goal once does not show that it still holds."""

    def closed(self) -> Repo:
        repo = self.repo(BASIC_PLAN)
        repo.gate("check", "G0.1")
        repo.gate("close", "G0.1")
        repo.commit("G0.1: receipts")
        return repo

    def test_verify_needs_a_passing_run_at_this_commit(self):
        repo = self.closed()
        self.assertEqual(repo.gate("verify", "--milestone", "M0").returncode, 0)
        repo.write("file.txt", "nope\n")
        repo.commit("break it")
        self.assertEqual(repo.state("G0.1"), "done")
        proc = repo.gate("verify", "--milestone", "M0")
        self.assertEqual(proc.returncode, 1)
        self.assertIn("the goal's paths have changed since", proc.stdout)
        self.assertEqual(repo.gate("check", "--milestone", "M0").returncode, 1)
        self.assertIn("check content failed", repo.gate("verify", "--milestone", "M0").stdout)

    def test_a_run_with_uncommitted_changes_does_not_verify(self):
        repo = self.closed()
        repo.write("file.txt", "nope\n")
        repo.commit("break it")
        repo.write("file.txt", "ok\n")
        self.assertEqual(repo.gate("check", "G0.1", "--allow-dirty").returncode, 0)
        repo.git("checkout", "file.txt")
        proc = repo.gate("verify", "--milestone", "M0")
        self.assertEqual(proc.returncode, 1)
        self.assertIn("recorded with uncommitted changes", proc.stdout)

    def test_a_sweep_at_the_commit_verifies(self):
        repo = self.closed()
        repo.write("file.txt", "ok\nand more\n")
        repo.commit("change that keeps it true")
        self.assertEqual(repo.gate("verify", "--milestone", "M0").returncode, 1)
        self.assertEqual(repo.gate("check", "--milestone", "M0").returncode, 0)
        self.assertEqual(repo.gate("verify", "--milestone", "M0").returncode, 0)


if __name__ == "__main__":
    unittest.main()
