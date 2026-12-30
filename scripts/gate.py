#!/usr/bin/env python3
"""Roadmap gate for Ratatoskr.

The plan is docs/roadmap/plan.toml. Evidence that a goal is done is kept as
receipts: one JSON object per line in docs/roadmap/receipts/<goal>.jsonl, each
tied to the commit it was recorded at. A goal's state is worked out from its
receipts every time, so nobody types "done" by hand.

Python standard library only, so it runs before any Rust dependency is
fetched.

    python3 scripts/gate.py status [-v] [--milestone M0]
    python3 scripts/gate.py next
    python3 scripts/gate.py show G0.1
    python3 scripts/gate.py start G0.1 --by NAME  (who is doing the work)
    python3 scripts/gate.py check G0.1            (or: check --milestone M0)
    python3 scripts/gate.py attest G0.4 owner --evidence "..."
    python3 scripts/gate.py review G0.2 --base SHA --verdict approve --findings f.json
    python3 scripts/gate.py close G0.1
    python3 scripts/gate.py verify --milestone M0 [--exclude G0.GATE]
    python3 scripts/gate.py lint [--no-drafts-in M1]
    python3 scripts/gate.py audit
    python3 scripts/gate.py import-receipts downloaded/G0.1.jsonl

Exit codes: 0 success, 1 a check or verification failed, 2 the request could
not be carried out (bad plan, dirty tree, rule refused).

The rules are described in docs/roadmap/PROCESS.md.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import math
import os
import re
import select
import signal
import subprocess
import sys
import time
import tomllib
from pathlib import Path

PLAN = "docs/roadmap/plan.toml"
RECEIPTS = "docs/roadmap/receipts"
TAIL_LINES = 40
TAIL_BYTES = 64 * 1024
DEFAULT_TIMEOUT = 900
KILL_GRACE = 5
# How long output is still read after a check's own process has ended. Only
# something it left running can keep the output open that long.
DRAIN_GRACE = 2
# Not passed on to checks: either could make a check pass without running.
SCRUBBED_ENV = ("BASH_ENV", "ENV", "GATE_PY_UNDER_TEST")
RECEIPT_TYPES = ("start", "check", "attest", "review", "close")
SHA_RE = re.compile(r"[0-9a-f]{40}([0-9a-f]{24})?")
PLAN_KEYS = ("meta", "milestone", "goal", "backlog")
MILESTONE_KEYS = ("id", "title", "status")
GOAL_KEYS = ("id", "milestone", "title", "outcome", "review", "depends", "paths", "check", "dropped")
CHECK_KEYS = ("id", "desc", "kind", "run", "expect_exit", "timeout", "by")
MILESTONE_STATUS = ("planned", "active", "done", "parked")
REVIEW_MODES = ("independent", "none")
SEVERITIES = ("critical", "high", "medium", "low", "nit")
RESOLUTIONS = ("open", "fixed", "waived", "deferred")
MUST_FIX = ("critical", "high")
ID_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]*")
WORKABLE = ("todo", "in-progress", "stale", "ready")


class GateError(Exception):
    """The request cannot be carried out. Reported on stderr with exit 2."""


# ------------------------------------------------------------------ git


def git(root: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess:
    # Bytes that are not UTF-8 (a file name, a diff of a binary) come through
    # as they are and go back to the same bytes with _raw().
    proc = subprocess.run(
        ["git", *args], cwd=root, capture_output=True,
        encoding="utf-8", errors="surrogateescape",
    )
    if check and proc.returncode != 0:
        raise GateError(f"git {' '.join(args)} failed: {proc.stderr.strip()}")
    return proc


def _raw(text: str) -> bytes:
    return text.encode("utf-8", "surrogateescape")


def repo_root() -> Path:
    proc = subprocess.run(
        ["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True
    )
    if proc.returncode != 0:
        raise GateError("not inside a git repository")
    return Path(proc.stdout.strip())


def head_commit(root: Path) -> str:
    proc = git(root, "rev-parse", "--verify", "HEAD^{commit}", check=False)
    if proc.returncode != 0:
        raise GateError("the repository has no commits yet")
    return proc.stdout.strip()


def uncommitted(root: Path) -> list[str]:
    """Changed or untracked paths, leaving out the receipts directory.

    Both names of a renamed file count, so that moving a file into the
    receipts directory is still a change. So does a file that git has been
    told not to look at.
    """
    out = git(root, "status", "--porcelain=v1", "-z", "--untracked-files=all").stdout
    entries = out.split("\0")
    paths = []
    index = 0
    while index < len(entries):
        entry = entries[index]
        index += 1
        if len(entry) < 4:
            continue
        names = [entry[3:]]
        if entry[0] in "RC" or entry[1] in "RC":
            if index < len(entries):
                names.append(entries[index])
                index += 1
        paths.extend(n for n in names if not n.startswith(RECEIPTS + "/"))
    for entry in git(root, "ls-files", "-v", "-z").stdout.split("\0"):
        # A lower-case tag is "assume unchanged"; S is "skip worktree".
        if len(entry) > 2 and (entry[0].islower() or entry[0] == "S"):
            name = entry[2:]
            if not name.startswith(RECEIPTS + "/"):
                paths.append(f"{name} (hidden from git status)")
    return paths


def require_clean(root: Path) -> None:
    changed = uncommitted(root)
    if changed:
        shown = ", ".join(changed[:5]) + (" ..." if len(changed) > 5 else "")
        raise GateError(f"the working tree has uncommitted changes: {shown}")


def descends(root: Path, sha: object, head: str) -> bool:
    if not isinstance(sha, str) or not sha:
        return False
    proc = git(root, "merge-base", "--is-ancestor", sha, head, check=False)
    return proc.returncode == 0


def paths_changed(root: Path, sha: str, head: str, goal: dict) -> bool:
    if sha == head:
        return False
    # Receipts never count as a change, even when a goal's paths contain them.
    proc = git(
        root, "diff", "--quiet", sha, head, "--",
        *goal.get("paths", []), f":(exclude){RECEIPTS}",
        check=False,
    )
    return proc.returncode != 0


def is_tracked(root: Path, pathspec: str) -> bool:
    return bool(git(root, "ls-files", "--", pathspec, check=False).stdout.strip())


# ------------------------------------------------------------------ plan


def load_plan(root: Path) -> dict:
    try:
        text = (root / PLAN).read_text(encoding="utf-8")
    except FileNotFoundError:
        raise GateError(f"{PLAN} not found") from None
    except UnicodeDecodeError:
        raise GateError(f"{PLAN} is not UTF-8 text") from None
    try:
        return tomllib.loads(text)
    except tomllib.TOMLDecodeError as err:
        raise GateError(f"{PLAN} is not valid TOML: {err}") from None


def goal_def(goal: dict) -> str:
    """A digest of what a goal asks for: its paths, its checks and whether it
    needs a review. A receipt carries the digest of the goal it was recorded
    for, and stops counting when the plan asks for something else."""
    checks = []
    for check in goal.get("check", []):
        kind = check.get("kind", "cmd")
        entry = {"id": check.get("id"), "kind": kind}
        if kind == "cmd":
            entry["run"] = check.get("run")
            entry["expect_exit"] = check.get("expect_exit", 0)
        else:
            entry["desc"] = check.get("desc")
            entry["by"] = check.get("by")
        checks.append(entry)
    asked = {
        "paths": sorted(str(p) for p in goal.get("paths", [])),
        "review": goal.get("review", "independent"),
        "checks": checks,
    }
    text = json.dumps(asked, sort_keys=True, ensure_ascii=True)
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def _tables(plan: dict, key: str) -> list[dict] | None:
    value = plan.get(key, [])
    if isinstance(value, list) and all(isinstance(item, dict) for item in value):
        return value
    return None


def goals_by_id(plan: dict) -> dict[str, dict]:
    return {g["id"]: g for g in plan.get("goal", []) if isinstance(g.get("id"), str)}


def get_goal(plan: dict, gid: str) -> dict:
    goal = goals_by_id(plan).get(gid)
    if goal is None:
        raise GateError(f"no goal named {gid} in {PLAN}")
    return goal


def checks_of(goal: dict, kind: str | None = None) -> list[dict]:
    checks = goal.get("check", [])
    if kind is None:
        return checks
    return [c for c in checks if c.get("kind", "cmd") == kind]


def is_draft(goal: dict) -> bool:
    return not goal.get("check")


def is_dropped(goal: dict) -> bool:
    return "dropped" in goal


def needs_review(goal: dict) -> bool:
    return goal.get("review", "independent") != "none"


def _text(value: object) -> bool:
    return isinstance(value, str) and bool(value.strip())


def _unknown(table: dict, known: tuple[str, ...], where: str) -> list[str]:
    return [f"{where}: unknown key {key!r}" for key in table if key not in known]


def lint(
    root: Path,
    plan: dict,
    no_drafts_in: str | None = None,
    warnings: list[str] | None = None,
) -> list[str]:
    """Every problem found in the plan, as readable lines. Empty means valid.

    What is worth saying but does not make the plan invalid goes to
    `warnings`, if a list is given for them.
    """
    milestones = _tables(plan, "milestone")
    goals = _tables(plan, "goal")
    if milestones is None:
        return ["[[milestone]] entries must be an array of tables"]
    if goals is None:
        return ["[[goal]] entries must be an array of tables"]

    problems: list[str] = _unknown(plan, PLAN_KEYS, "plan")
    milestone_ids: set[str] = set()
    for m in milestones:
        mid = m.get("id")
        if not isinstance(mid, str) or not ID_RE.fullmatch(mid):
            problems.append(f"milestone id {mid!r} is missing or malformed")
            continue
        if mid in milestone_ids:
            problems.append(f"milestone {mid} is defined twice")
        milestone_ids.add(mid)
        if not _text(m.get("title")):
            problems.append(f"milestone {mid} has no title")
        status = m.get("status")
        if not isinstance(status, str) or status not in MILESTONE_STATUS:
            problems.append(f"milestone {mid}: status must be one of {', '.join(MILESTONE_STATUS)}")
        problems.extend(_unknown(m, MILESTONE_KEYS, f"milestone {mid}"))

    by_id: dict[str, dict] = {}
    for g in goals:
        gid = g.get("id")
        if not isinstance(gid, str) or not ID_RE.fullmatch(gid):
            problems.append(f"goal id {gid!r} is missing or malformed")
            continue
        if gid in by_id:
            problems.append(f"goal {gid} is defined twice")
        by_id[gid] = g

    for gid, g in by_id.items():
        problems.extend(_unknown(g, GOAL_KEYS, gid))
        if not isinstance(g.get("milestone"), str) or g["milestone"] not in milestone_ids:
            problems.append(f"{gid}: milestone {g.get('milestone')!r} is not defined")
        for key in ("title", "outcome"):
            if not _text(g.get(key)):
                problems.append(f"{gid}: {key} is missing")
        review = g.get("review", "independent")
        if not isinstance(review, str) or review not in REVIEW_MODES:
            problems.append(f"{gid}: review must be one of {', '.join(REVIEW_MODES)}")
        if is_dropped(g) and not _text(g["dropped"]):
            problems.append(f"{gid}: dropped needs a reason")

        deps = g.get("depends", [])
        if not isinstance(deps, list) or not all(isinstance(d, str) for d in deps):
            problems.append(f"{gid}: depends must be a list of goal ids")
            g["depends"] = []
        else:
            for dep in deps:
                if dep == gid:
                    problems.append(f"{gid}: depends on itself")
                elif dep not in by_id:
                    problems.append(f"{gid}: depends on unknown goal {dep}")

        checks = g.get("check", [])
        if not isinstance(checks, list) or not all(isinstance(c, dict) for c in checks):
            problems.append(f"{gid}: [[goal.check]] entries must be an array of tables")
            g["check"] = []
            continue
        seen: set[str] = set()
        for c in checks:
            cid = c.get("id")
            if not isinstance(cid, str) or not ID_RE.fullmatch(cid):
                problems.append(f"{gid}: check id {cid!r} is missing or malformed")
                continue
            if cid in seen:
                problems.append(f"{gid}: check {cid} is defined twice")
            seen.add(cid)
            problems.extend(_unknown(c, CHECK_KEYS, f"{gid}/{cid}"))
            if not _text(c.get("desc")):
                problems.append(f"{gid}/{cid}: desc is missing")
            kind = c.get("kind", "cmd")
            if kind == "cmd":
                if not _text(c.get("run")):
                    problems.append(f"{gid}/{cid}: a cmd check needs run")
                expect = c.get("expect_exit", 0)
                if isinstance(expect, bool) or not isinstance(expect, int):
                    problems.append(f"{gid}/{cid}: expect_exit must be an integer")
                timeout = c.get("timeout", DEFAULT_TIMEOUT)
                if (
                    isinstance(timeout, bool)
                    or not isinstance(timeout, (int, float))
                    or not math.isfinite(timeout)
                    or timeout <= 0
                ):
                    problems.append(f"{gid}/{cid}: timeout must be a positive number of seconds")
                if "by" in c:
                    problems.append(f"{gid}/{cid}: only a manual check says who attests it")
            elif kind == "manual":
                if "run" in c:
                    problems.append(f"{gid}/{cid}: a manual check has no run")
                if "by" in c and not _text(c["by"]):
                    problems.append(f"{gid}/{cid}: by must name who may attest it")
            else:
                problems.append(f"{gid}/{cid}: kind must be cmd or manual")

        if checks and not is_dropped(g):
            paths = g.get("paths")
            if not isinstance(paths, list) or not paths or not all(_text(p) for p in paths):
                problems.append(f"{gid}: paths must be a non-empty list of path strings")
                g["paths"] = []
            elif not _closed(root, gid):
                # A path may be named before anything exists there, so that
                # a goal can list what it is about to create.
                for path in paths:
                    if warnings is not None and not is_tracked(root, path):
                        warnings.append(f"{gid}: path {path!r} matches no tracked file yet")

    problems.extend(_cycles(by_id))

    if not problems:
        for m in milestones:
            if m.get("status") != "done":
                continue
            for gid, g in by_id.items():
                if g.get("milestone") != m["id"] or is_dropped(g):
                    continue
                if is_draft(g):
                    problems.append(f"milestone {m['id']} is marked done but {gid} is a draft")
                elif not _closed(root, gid):
                    problems.append(f"milestone {m['id']} is marked done but {gid} is not closed")

    if no_drafts_in is not None:
        if no_drafts_in not in milestone_ids:
            problems.append(f"milestone {no_drafts_in} is not defined")
        for gid, g in by_id.items():
            if g.get("milestone") == no_drafts_in and is_draft(g) and not is_dropped(g):
                problems.append(f"{gid}: still a draft (no checks) in {no_drafts_in}")
    return problems


def _cycles(by_id: dict[str, dict]) -> list[str]:
    state: dict[str, int] = {}
    found: list[str] = []

    def visit(gid: str, trail: list[str]) -> None:
        if state.get(gid) == 2:
            return
        if state.get(gid) == 1:
            loop = trail[trail.index(gid):] + [gid]
            found.append("dependency cycle: " + " -> ".join(loop))
            return
        state[gid] = 1
        for dep in by_id[gid].get("depends", []):
            if dep in by_id and dep != gid:
                visit(dep, trail + [gid])
        state[gid] = 2

    for gid in by_id:
        visit(gid, [])
    return found


# ------------------------------------------------------------------ receipts


def receipts_path(root: Path, gid: str) -> Path:
    return root / RECEIPTS / f"{gid}.jsonl"


def _is_sha(value: object) -> bool:
    return isinstance(value, str) and bool(SHA_RE.fullmatch(value))


def receipt_problem(gid: str, receipt: object) -> str:
    """Empty if a receipt is one this tool could have written for the goal."""
    if not isinstance(receipt, dict):
        return "is not a JSON object"
    kind = receipt.get("type")
    if kind not in RECEIPT_TYPES:
        return f"has unknown type {kind!r}"
    if receipt.get("goal") != gid:
        return f"is for goal {receipt.get('goal')!r}, not {gid}"
    if not _text(receipt.get("actor")):
        return "names no actor"
    commits = ("base", "head") if kind == "review" else ("sha",)
    for key in commits:
        if not _is_sha(receipt.get(key)):
            return f"{key} is not a full commit hash"
    if kind == "check":
        checks = receipt.get("checks")
        if not isinstance(checks, list) or not all(isinstance(c, dict) for c in checks):
            return "checks is not a list of results"
        if not isinstance(receipt.get("pass"), bool):
            return "pass is not true or false"
    if kind == "attest" and not _text(receipt.get("check")):
        return "names no check"
    if kind == "review":
        if receipt.get("verdict") not in ("approve", "changes"):
            return "verdict is not approve or changes"
        findings = receipt.get("findings")
        if not isinstance(findings, list) or not all(isinstance(f, dict) for f in findings):
            return "findings is not a list of findings"
    return ""


def read_receipts(root: Path, gid: str) -> list[dict]:
    path = receipts_path(root, gid)
    if not path.exists():
        return []
    try:
        text = path.read_bytes().decode("utf-8")
    except UnicodeDecodeError:
        raise GateError(f"{path.name} is not UTF-8 text") from None
    receipts = []
    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip():
            continue
        try:
            receipt = json.loads(line)
        except json.JSONDecodeError:
            raise GateError(f"{path.name}: line {number} is not valid JSON") from None
        problem = receipt_problem(gid, receipt)
        if problem:
            raise GateError(f"{path.name}: line {number} {problem}")
        receipts.append(receipt)
    return receipts


def append_receipt(root: Path, gid: str, receipt: dict) -> None:
    path = receipts_path(root, gid)
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.exists():
        existing = path.read_bytes()
        if existing and not existing.endswith(b"\n"):
            # Appending would join two records into one unreadable line.
            raise GateError(f"{path.name} does not end with a newline: repair it first")
    with path.open("a", encoding="utf-8") as handle:
        handle.write(json.dumps(receipt, sort_keys=True) + "\n")


def _closed(root: Path, gid: str) -> bool:
    return any(r.get("type") == "close" for r in read_receipts(root, gid))


def timestamp() -> str:
    return datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")


def actor_name(root: Path, explicit: str | None) -> str:
    name = explicit or os.environ.get("GATE_ACTOR")
    if not name:
        name = git(root, "config", "user.name", check=False).stdout.strip()
    if not _text(name):
        raise GateError("no actor name: pass --by, set GATE_ACTOR or set git user.name")
    return " ".join(name.split())


def same_person(name: object) -> str:
    """Names compare without regard to case or spacing."""
    return " ".join(str(name or "").split()).casefold()


def freshness(root: Path, receipt: dict, goal: dict, head: str, key: str = "sha") -> str:
    """Empty if the receipt still counts at HEAD, otherwise why it does not."""
    if receipt.get("dirty"):
        if receipt.get("moved"):
            return "the commit or the files changed while it was being recorded"
        return "it was recorded with uncommitted changes"
    sha = receipt.get(key)
    if not descends(root, sha, head):
        return "HEAD does not descend from the commit it was recorded at"
    if paths_changed(root, sha, head, goal):
        return "the goal's paths have changed since"
    if redefined(receipt, goal):
        return REDEFINED
    return ""


REDEFINED = "the plan asks something else of the goal than when it was recorded"


def redefined(receipt: dict, goal: dict) -> bool:
    # Receipts from before definitions were recorded carry none.
    return "def" in receipt and receipt["def"] != goal_def(goal)


def implementers(receipts: list[dict]) -> set[str]:
    """Everyone who may not review a goal: whoever declared they were doing
    its work, and whoever ran its checks."""
    return {
        same_person(r.get("actor")) for r in receipts if r.get("type") in ("start", "check")
    }


def carried_forward(earlier: list[dict], findings: list[dict]) -> list[str]:
    """What stops `findings` from settling the findings of earlier rounds.

    An approval answers for every finding any round raised: each must be
    listed again with how it ended, and none may be listed as less severe
    than it was first recorded, which would let a must-fix finding be waived.
    """
    worst: dict[str, int] = {}
    for review in earlier:
        for finding in review.get("findings") or []:
            fid, severity = finding.get("id"), finding.get("severity")
            if isinstance(fid, str) and severity in SEVERITIES:
                rank = SEVERITIES.index(severity)
                worst[fid] = min(rank, worst.get(fid, rank))
    listed = {f.get("id"): f for f in findings if isinstance(f, dict)}
    problems = []
    for fid, rank in worst.items():
        now = listed.get(fid)
        if now is None:
            problems.append(f"{fid}: raised in an earlier round and not listed")
        elif now.get("resolution") == "open":
            problems.append(f"{fid}: still open")
        elif now.get("severity") not in SEVERITIES or SEVERITIES.index(now["severity"]) > rank:
            problems.append(f"{fid}: was {SEVERITIES[rank]} and cannot be listed as less")
    return problems


# ------------------------------------------------------------------ state


def check_run_state(root: Path, goal: dict, receipts: list[dict], head: str) -> tuple[bool, list[str]]:
    """Whether the latest run of a goal's command checks is stale, and what
    is wrong with it. Nothing wrong means every check as the plan has it now
    passed, on a clean tree, at a commit that still counts."""
    cmd_checks = checks_of(goal, "cmd")
    runs = [r for r in receipts if r.get("type") == "check"]
    if not cmd_checks:
        return False, []
    if not runs:
        return False, ["checks have not been run"]
    last = runs[-1]
    why = freshness(root, last, goal, head)
    if why and why != REDEFINED:
        return True, [f"the last check run is stale: {why}"]
    stale = False
    reasons = []
    recorded = {c.get("id"): c for c in last["checks"]}
    for check in cmd_checks:
        got = recorded.get(check["id"])
        if (
            got is None
            or got.get("run") != check["run"]
            or got.get("expect_exit") != check.get("expect_exit", 0)
        ):
            stale = True
            reasons.append(f"check {check['id']} was added or changed since the last run")
        elif got.get("pass") is not True:
            reasons.append(f"check {check['id']} failed")
    if why and not stale:
        # Its paths or its manual checks changed, not a command.
        return True, [f"the last check run is stale: {why}"]
    return stale, reasons


def close_counts(goal: dict, receipts: list[dict], index: int) -> bool:
    """Whether the close receipt at `index` has before it what closing needs:
    a passing run of the checks and, where a review is needed, an approval.
    A close line typed into the file by hand has neither."""
    before = receipts[:index]
    if checks_of(goal, "cmd") and not any(
        r.get("type") == "check" and r.get("pass") is True and not r.get("dirty") for r in before
    ):
        return False
    if needs_review(goal) and not any(
        r.get("type") == "review" and r.get("verdict") == "approve" for r in before
    ):
        return False
    return True


def evaluate(root: Path, plan: dict, gid: str, head: str, _seen: dict | None = None) -> dict:
    """A goal's state and, if it is not done, what still stands in the way."""
    cache = {} if _seen is None else _seen
    if gid in cache:
        return cache[gid]
    goal = get_goal(plan, gid)
    receipts = read_receipts(root, gid)
    result = {"id": gid, "state": "todo", "reasons": [], "blocked_by": []}
    cache[gid] = result

    if is_dropped(goal):
        result["state"] = "dropped"
        return result
    if is_draft(goal):
        result["state"] = "draft"
        return result
    for index, receipt in enumerate(receipts):
        if (
            receipt.get("type") == "close"
            and descends(root, receipt.get("sha"), head)
            and close_counts(goal, receipts, index)
        ):
            result["state"] = "done"
            return result

    reasons: list[str] = result["reasons"]
    stale, problems = check_run_state(root, goal, receipts, head)
    reasons.extend(problems)

    for check in checks_of(goal, "manual"):
        attests = [
            r for r in receipts if r.get("type") == "attest" and r.get("check") == check["id"]
        ]
        if not attests:
            reasons.append(f"manual check {check['id']} is not attested")
            continue
        why = freshness(root, attests[-1], goal, head)
        if why:
            stale = True
            reasons.append(f"the attestation of {check['id']} is stale: {why}")
        elif not may_attest(check, attests[-1].get("actor")):
            reasons.append(f"manual check {check['id']} is for {check['by']} to attest")

    if needs_review(goal):
        reviews = [r for r in receipts if r.get("type") == "review"]
        if not any(r.get("type") == "start" for r in receipts):
            reasons.append("nobody has said they are doing the work: run gate.py start")
        if not reviews:
            reasons.append("no review recorded")
        else:
            last = reviews[-1]
            if last.get("verdict") != "approve":
                reasons.append("the latest review asks for changes")
            else:
                why = freshness(root, last, goal, head, key="head")
                if why:
                    stale = True
                    reasons.append(f"the approving review is stale: {why}")
                if same_person(last.get("actor")) in implementers(receipts):
                    reasons.append("the reviewer also did this goal's work or ran its checks")
                for problem in carried_forward(reviews[:-1], last["findings"]):
                    reasons.append(f"the approving review does not settle {problem}")

    for dep in goal.get("depends", []):
        # A dropped goal asks for nothing, so it holds nothing up.
        if evaluate(root, plan, dep, head, cache)["state"] not in ("done", "dropped"):
            result["blocked_by"].append(dep)

    if result["blocked_by"]:
        result["state"] = "blocked"
    elif not reasons:
        result["state"] = "ready"
    elif stale:
        result["state"] = "stale"
    elif receipts:
        result["state"] = "in-progress"
    return result


# ------------------------------------------------------------------ checks


def _stop(proc: subprocess.Popen, sig: int) -> None:
    try:
        os.killpg(proc.pid, sig)
    except (ProcessLookupError, PermissionError):
        pass


def run_command(root: Path, command: str, timeout: float) -> tuple[int, str, str, bool]:
    """Run one check in its own process group.

    Returns its exit code, the end of its output, the SHA-256 of all of its
    output, and whether it ran out of time. Output is read as it comes and
    only its end is kept, so a check cannot fill memory or the receipt.
    Whatever the check leaves running in its group is stopped, however this
    ends; something that has left the group cannot be, and is not waited for.
    """
    env = {k: v for k, v in os.environ.items() if k not in SCRUBBED_ENV}
    proc = subprocess.Popen(
        ["bash", "-c", command],
        cwd=root,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        stdin=subprocess.DEVNULL,
        start_new_session=True,
        env=env,
    )
    assert proc.stdout is not None
    fd = proc.stdout.fileno()
    digest = hashlib.sha256()
    tail = b""
    deadline = time.monotonic() + timeout
    ended_at: float | None = None
    timed_out = False
    try:
        while True:
            now = time.monotonic()
            if ended_at is None and proc.poll() is not None:
                ended_at = now
            if ended_at is not None and now - ended_at > DRAIN_GRACE:
                break
            if ended_at is None and now >= deadline:
                timed_out = True
                break
            if select.select([fd], [], [], 0.2)[0]:
                chunk = os.read(fd, 65536)
                if not chunk:
                    break
                digest.update(chunk)
                tail = (tail + chunk)[-TAIL_BYTES:]
        if not timed_out and proc.poll() is None:
            # It closed its output and is still running.
            try:
                proc.wait(timeout=max(0.0, deadline - time.monotonic()))
            except subprocess.TimeoutExpired:
                timed_out = True
    finally:
        _stop(proc, signal.SIGTERM)
        try:
            proc.wait(timeout=KILL_GRACE)
        except subprocess.TimeoutExpired:
            pass
        _stop(proc, signal.SIGKILL)
        proc.wait()
        proc.stdout.close()
    lines = tail.decode("utf-8", "replace").splitlines()
    return proc.returncode, "\n".join(lines[-TAIL_LINES:]), digest.hexdigest(), timed_out


def run_goal_checks(root: Path, goal: dict, who: str, allow_dirty: bool) -> dict:
    # The commit is read before the checks, not after: a receipt vouches for
    # what was there when they began.
    head = head_commit(root)
    dirty = bool(uncommitted(root))
    if dirty and not allow_dirty:
        require_clean(root)
    results = []
    interrupted = False
    for check in checks_of(goal, "cmd"):
        expect = check.get("expect_exit", 0)
        started = time.monotonic()
        try:
            code, tail, digest, timed_out = run_command(
                root, check["run"], check.get("timeout", DEFAULT_TIMEOUT)
            )
        except KeyboardInterrupt:
            interrupted = True
            results.append(
                {
                    "id": check["id"],
                    "run": check["run"],
                    "expect_exit": expect,
                    "exit": None,
                    "timed_out": False,
                    "interrupted": True,
                    "pass": False,
                    "seconds": round(time.monotonic() - started, 2),
                }
            )
            print(f"  FAIL  {check['id']}  (interrupted)")
            break
        passed = (code == expect) and not timed_out
        results.append(
            {
                "id": check["id"],
                "run": check["run"],
                "expect_exit": expect,
                "exit": code,
                "timed_out": timed_out,
                "pass": passed,
                "seconds": round(time.monotonic() - started, 2),
                "output_sha256": digest,
                "tail": tail,
            }
        )
        note = "timed out" if timed_out else f"exit {code}"
        print(f"  {'pass' if passed else 'FAIL'}  {check['id']}  ({note})")
        if not passed and tail:
            print("        " + "\n        ".join(tail.splitlines()[-8:]))
    # If a commit was made, or a file changed, while the checks ran, nobody
    # can say what they ran against: the run is kept and does not count.
    moved = head_commit(root) != head or (not dirty and bool(uncommitted(root)))
    receipt = {
        "type": "check",
        "goal": goal["id"],
        "actor": who,
        "sha": head,
        "dirty": dirty or moved,
        "def": goal_def(goal),
        "ts": timestamp(),
        "pass": not interrupted and all(r["pass"] for r in results),
        "checks": results,
    }
    if moved:
        receipt["moved"] = True
    if interrupted:
        receipt["interrupted"] = True
    append_receipt(root, goal["id"], receipt)
    if interrupted:
        raise KeyboardInterrupt
    return receipt


def _runnable(goal: dict) -> None:
    if is_dropped(goal):
        raise GateError(f"{goal['id']} is dropped")
    if is_draft(goal):
        raise GateError(f"{goal['id']} is a draft: give it checks before working on it")


def cmd_start(root: Path, plan: dict, args: argparse.Namespace) -> int:
    goal = get_goal(plan, args.goal)
    _runnable(goal)
    who = actor_name(root, args.by)
    receipts = read_receipts(root, goal["id"])
    if any(r.get("type") == "close" for r in receipts):
        raise GateError(f"{goal['id']} is already closed")
    reviewers = {same_person(r.get("actor")) for r in receipts if r.get("type") == "review"}
    if same_person(who) in reviewers:
        raise GateError(f"{who} has reviewed this goal and cannot also do its work")
    append_receipt(
        root,
        goal["id"],
        {
            "type": "start",
            "goal": goal["id"],
            "actor": who,
            "sha": head_commit(root),
            "ts": timestamp(),
        },
    )
    print(f"{goal['id']}: {who} is doing the work")
    return 0


def cmd_check(root: Path, plan: dict, args: argparse.Namespace) -> int:
    who = actor_name(root, args.by)
    if args.milestone and args.goal:
        raise GateError("name a goal or pass --milestone, not both")
    if args.milestone:
        _selected(plan, args.milestone)
        goals = [
            g
            for g in plan.get("goal", [])
            if g.get("milestone") == args.milestone
            and not is_draft(g)
            and not is_dropped(g)
            and checks_of(g, "cmd")
        ]
        if not goals:
            raise GateError(f"no goals with command checks in milestone {args.milestone}")
    elif args.goal:
        goal = get_goal(plan, args.goal)
        _runnable(goal)
        if not checks_of(goal, "cmd"):
            raise GateError(f"{args.goal} has only manual checks: use attest")
        goals = [goal]
    else:
        raise GateError("name a goal or pass --milestone")
    failed = False
    for goal in goals:
        print(f"{goal['id']}: {goal['title']}")
        receipt = run_goal_checks(root, goal, who, args.allow_dirty)
        failed = failed or not receipt["pass"]
        if receipt.get("moved"):
            print("  note: the commit or the files changed while the checks ran, so this run does not count")
            failed = True
        elif receipt["dirty"]:
            print("  note: recorded with uncommitted changes, so this run does not count")
    return 1 if failed else 0


def may_attest(check: dict, actor: object) -> bool:
    """A manual check that says `by` is attested only under that name, or
    under it followed by a colon and who exactly ("owner:theron")."""
    by = check.get("by")
    if not _text(by):
        return True
    name, wanted = same_person(actor), same_person(by)
    return name == wanted or name.startswith(wanted + ":")


def cmd_attest(root: Path, plan: dict, args: argparse.Namespace) -> int:
    goal = get_goal(plan, args.goal)
    _runnable(goal)
    manual = {c["id"]: c for c in checks_of(goal, "manual")}
    if args.check not in manual:
        raise GateError(f"{args.goal} has no manual check named {args.check}")
    if not _text(args.evidence):
        raise GateError("evidence is required: say what was observed")
    who = actor_name(root, args.by)
    if not may_attest(manual[args.check], who):
        by = manual[args.check]["by"]
        raise GateError(
            f"{args.check} is for {by} to attest: record it with --by {by} or --by {by}:NAME, "
            "and only if it is theirs"
        )
    require_clean(root)
    append_receipt(
        root,
        goal["id"],
        {
            "type": "attest",
            "goal": goal["id"],
            "check": args.check,
            "actor": who,
            "evidence": args.evidence.strip(),
            "sha": head_commit(root),
            "dirty": False,
            "def": goal_def(goal),
            "ts": timestamp(),
        },
    )
    print(f"{goal['id']}: attested {args.check}")
    return 0


# ------------------------------------------------------------------ review


def validate_findings(findings: object, verdict: str) -> list[str]:
    if not isinstance(findings, list):
        return ["findings must be a JSON list"]
    problems: list[str] = []
    seen: set[str] = set()
    for index, finding in enumerate(findings):
        if not isinstance(finding, dict):
            problems.append(f"finding {index + 1} is not an object")
            continue
        fid = finding.get("id")
        label = fid if _text(fid) else f"finding {index + 1}"
        if not _text(fid):
            problems.append(f"{label}: id is missing")
        elif fid in seen:
            problems.append(f"{label}: id is used twice")
        seen.add(str(fid))
        if not _text(finding.get("summary")):
            problems.append(f"{label}: summary is missing")
        severity = finding.get("severity")
        resolution = finding.get("resolution")
        if severity not in SEVERITIES:
            problems.append(f"{label}: severity must be one of {', '.join(SEVERITIES)}")
        if resolution not in RESOLUTIONS:
            problems.append(f"{label}: resolution must be one of {', '.join(RESOLUTIONS)}")
            continue
        if severity in MUST_FIX and resolution in ("waived", "deferred"):
            problems.append(f"{label}: a {severity} finding must be fixed, not {resolution}")
        if resolution in ("waived", "deferred") and not _text(finding.get("note")):
            problems.append(f"{label}: {resolution} needs a note saying why")
        if resolution == "deferred" and not _text(finding.get("ref")):
            problems.append(f"{label}: deferred needs ref, the goal or issue that will handle it")
        if verdict == "approve" and resolution == "open":
            problems.append(f"{label}: still open, so the verdict cannot be approve")
    return problems


def cmd_review(root: Path, plan: dict, args: argparse.Namespace) -> int:
    goal = get_goal(plan, args.goal)
    _runnable(goal)
    if not needs_review(goal):
        raise GateError(f"{args.goal} is marked review = \"none\"")
    require_clean(root)
    head = head_commit(root)
    who = actor_name(root, args.by)
    receipts = read_receipts(root, goal["id"])
    if evaluate(root, plan, goal["id"], head)["state"] == "done":
        # A review of closed work would change nothing and be seen by nobody.
        raise GateError(f"{goal['id']} is closed: what a later review finds needs a goal of its own")
    starts = [r for r in receipts if r.get("type") == "start"]
    if not starts:
        raise GateError(
            f"nobody has said they are doing {goal['id']}'s work, so a reviewer cannot be told "
            "from its implementer: the implementer runs gate.py start first"
        )
    if same_person(who) in implementers(receipts):
        raise GateError(f"{who} did this goal's work or ran its checks and cannot also review it")

    resolved = git(root, "rev-parse", "--verify", f"{args.base}^{{commit}}", check=False)
    if resolved.returncode != 0:
        raise GateError(f"--base {args.base} is not a commit")
    base = resolved.stdout.strip()
    if not descends(root, base, head):
        raise GateError("--base must be an ancestor of HEAD")
    if not paths_changed(root, base, head, goal):
        raise GateError(
            "there is nothing to review: nothing in the goal's paths differs between --base and HEAD"
        )
    if not descends(root, base, starts[0]["sha"]):
        raise GateError("--base is later than where the work began, so it would leave work out")
    diff = _raw(git(root, "diff", base, head).stdout)

    findings: object = []
    if args.findings:
        try:
            findings = json.loads(Path(args.findings).read_bytes().decode("utf-8"))
        except FileNotFoundError:
            raise GateError(f"findings file {args.findings} not found") from None
        except (json.JSONDecodeError, UnicodeDecodeError) as err:
            raise GateError(f"findings file is not valid JSON: {err}") from None
    problems = validate_findings(findings, args.verdict)
    if not problems and args.verdict == "approve":
        earlier = [r for r in receipts if r.get("type") == "review"]
        problems = carried_forward(earlier, findings)
    if problems:
        raise GateError("findings rejected:\n  " + "\n  ".join(problems))

    append_receipt(
        root,
        goal["id"],
        {
            "type": "review",
            "goal": goal["id"],
            "actor": who,
            "verdict": args.verdict,
            "base": base,
            "head": head,
            "diffstat": git(root, "diff", "--shortstat", base, head).stdout.strip(),
            "diff_sha256": hashlib.sha256(diff).hexdigest(),
            "findings": findings,
            "method": args.method or "",
            "dirty": False,
            "def": goal_def(goal),
            "ts": timestamp(),
        },
    )
    print(f"{goal['id']}: review recorded, verdict {args.verdict}")
    return 0


# ------------------------------------------------------------------ close, report


def cmd_close(root: Path, plan: dict, args: argparse.Namespace) -> int:
    goal = get_goal(plan, args.goal)
    _runnable(goal)
    require_clean(root)
    head = head_commit(root)
    result = evaluate(root, plan, goal["id"], head)
    if result["state"] == "done":
        raise GateError(f"{goal['id']} is already closed")
    if result["state"] != "ready":
        lines = list(result["reasons"])
        lines += [f"depends on {dep}, which is not done" for dep in result["blocked_by"]]
        raise GateError(f"{goal['id']} cannot be closed yet:\n  " + "\n  ".join(lines))
    append_receipt(
        root,
        goal["id"],
        {
            "type": "close",
            "goal": goal["id"],
            "actor": actor_name(root, args.by),
            "sha": head,
            "def": goal_def(goal),
            "ts": timestamp(),
        },
    )
    print(f"{goal['id']}: closed at {head[:10]}")
    return 0


def _selected(plan: dict, milestone: str | None) -> list[dict]:
    goals = plan.get("goal", [])
    if milestone is None:
        return goals
    if milestone not in {m.get("id") for m in plan.get("milestone", [])}:
        raise GateError(f"milestone {milestone} is not defined")
    return [g for g in goals if g.get("milestone") == milestone]


def cmd_status(root: Path, plan: dict, args: argparse.Namespace) -> int:
    head = head_commit(root)
    cache: dict = {}
    for milestone in plan.get("milestone", []):
        if args.milestone and milestone["id"] != args.milestone:
            continue
        print(f"{milestone['id']}  {milestone['title']}  [{milestone['status']}]")
        for goal in _selected(plan, milestone["id"]):
            result = evaluate(root, plan, goal["id"], head, cache)
            print(f"  {goal['id']:<10} {result['state']:<12} {goal['title']}")
            if args.verbose:
                for reason in result["reasons"]:
                    print(f"             - {reason}")
                for dep in result["blocked_by"]:
                    print(f"             - waiting on {dep}")
    if args.milestone:
        _selected(plan, args.milestone)
    return 0


def cmd_next(root: Path, plan: dict, args: argparse.Namespace) -> int:
    head = head_commit(root)
    active = {m["id"] for m in plan.get("milestone", []) if m.get("status") == "active"}
    cache: dict = {}
    for goal in plan.get("goal", []):
        if goal.get("milestone") not in active:
            continue
        result = evaluate(root, plan, goal["id"], head, cache)
        if result["state"] in WORKABLE:
            print(f"{goal['id']}  [{result['state']}]  {goal['title']}")
            print(f"  outcome: {goal['outcome']}")
            for reason in result["reasons"]:
                print(f"  - {reason}")
            return 0
    print("nothing actionable in the active milestones")
    return 0


def cmd_show(root: Path, plan: dict, args: argparse.Namespace) -> int:
    goal = get_goal(plan, args.goal)
    result = evaluate(root, plan, goal["id"], head_commit(root))
    print(f"{goal['id']}  [{result['state']}]  {goal['title']}")
    print(f"milestone: {goal['milestone']}")
    print(f"outcome:   {goal['outcome']}")
    print(f"review:    {goal.get('review', 'independent')}")
    if goal.get("depends"):
        print(f"depends:   {', '.join(goal['depends'])}")
    if goal.get("paths"):
        print(f"paths:     {', '.join(goal['paths'])}")
    if is_dropped(goal):
        print(f"dropped:   {goal['dropped']}")
    for check in checks_of(goal):
        kind = check.get("kind", "cmd")
        who = f", attested by {check['by']}" if check.get("by") else ""
        print(f"check {check['id']} ({kind}{who}): {check['desc']}")
        if kind == "cmd":
            print(f"    $ {check['run']}")
    for reason in result["reasons"]:
        print(f"open: {reason}")
    for dep in result["blocked_by"]:
        print(f"open: waiting on {dep}")
    receipts = read_receipts(root, goal["id"])
    if receipts:
        print("receipts:")
    for r in receipts:
        kind = r.get("type")
        detail = ""
        if kind == "check":
            detail = "pass" if r.get("pass") else "FAIL"
            if r.get("moved"):
                detail += " (the tree changed during the run)"
            elif r.get("dirty"):
                detail += " (uncommitted changes)"
        elif kind == "attest":
            detail = f"{r.get('check')}: {r.get('evidence')}"
        elif kind == "review":
            detail = f"{r.get('verdict')}, {len(r.get('findings') or [])} finding(s)"
        commit = str(r.get("sha") or r.get("head") or "")[:10]
        print(f"  {r.get('ts')}  {kind:<7} {commit:<10} {r.get('actor')}  {detail}")
    return 0


def cmd_verify(root: Path, plan: dict, args: argparse.Namespace) -> int:
    """Exit 0 only if every goal asked about is closed and, at this commit,
    has a clean passing run of its checks as the plan has them now. Closing
    a goal once does not show that it still holds: run `check --milestone`
    at the commit to be verified first."""
    head = head_commit(root)
    excluded = set(args.exclude or [])
    cache: dict = {}
    failures: list[str] = []
    counted = 0
    for goal in _selected(plan, args.milestone):
        gid = goal["id"]
        if gid in excluded:
            continue
        if args.milestone is None and is_draft(goal):
            continue
        state = evaluate(root, plan, gid, head, cache)["state"]
        if state == "dropped":
            continue
        counted += 1
        if state != "done":
            failures.append(f"{gid} is {state}, not done")
            continue
        receipts = read_receipts(root, gid)
        _, problems = check_run_state(root, goal, receipts, head)
        for problem in problems:
            failures.append(f"{gid} is closed but {problem}: run its checks at this commit")
        reviews = [r for r in receipts if r.get("type") == "review"]
        if needs_review(goal) and reviews and reviews[-1].get("verdict") != "approve":
            failures.append(f"{gid} is closed but its latest review asks for changes")
    if not counted:
        failures.append("there are no goals to verify")
    for line in failures:
        print(line)
    if failures:
        return 1
    print("verified")
    return 0


def cmd_lint(root: Path, plan: dict, args: argparse.Namespace) -> int:
    warnings: list[str] = []
    problems = lint(root, plan, args.no_drafts_in, warnings)
    for line in warnings:
        print(f"warning: {line}", file=sys.stderr)
    for line in problems:
        print(line, file=sys.stderr)
    if problems:
        return 2
    print("plan is valid")
    return 0


# ------------------------------------------------------------------ receipts as files


def receipt_files(root: Path) -> list[str]:
    out = git(root, "ls-files", "-z", "--", RECEIPTS).stdout
    return [name for name in out.split("\0") if name.endswith(".jsonl")]


def cmd_audit(root: Path, plan: dict, args: argparse.Namespace) -> int:
    """Exit 0 only if no receipt was ever edited or removed: through the
    whole history, every version of every receipt file begins with the
    version before it, and each file holds receipts for its own goal."""
    head = head_commit(root)
    failures: list[str] = []
    listed = git(root, "log", "--format=%H", "--name-only", "--diff-filter=D", head, "--", RECEIPTS)
    for line in listed.stdout.splitlines():
        if line.endswith(".jsonl"):
            failures.append(f"{line} was deleted at some point in the history")
    for name in receipt_files(root):
        commits = git(root, "log", "--format=%H", "--reverse", head, "--", name).stdout.split()
        previous = b""
        for commit in commits:
            shown = git(root, "show", f"{commit}:{name}", check=False)
            if shown.returncode != 0:
                continue
            content = _raw(shown.stdout)
            if not content.startswith(previous):
                failures.append(f"{name}: commit {commit[:10]} changes or removes earlier receipts")
            previous = content
        path = root / name
        if not path.exists():
            failures.append(f"{name} is missing from the working tree")
        elif not path.read_bytes().startswith(previous):
            failures.append(f"{name}: the working copy changes or removes committed receipts")
    for path in sorted((root / RECEIPTS).glob("*.jsonl")):
        try:
            read_receipts(root, path.stem)
        except GateError as err:
            failures.append(str(err))
    for line in failures:
        print(line)
    if failures:
        return 1
    print("receipts are append-only and well formed")
    return 0


def cmd_import_receipts(root: Path, plan: dict, args: argparse.Namespace) -> int:
    """Take in receipts recorded elsewhere (the hosted run's artifact) without
    losing any recorded here since: lines not yet present are appended."""
    goals = goals_by_id(plan)
    added = 0
    for given in args.files:
        source = Path(given)
        gid = source.stem
        if gid not in goals:
            raise GateError(f"{source.name}: no goal named {gid}")
        try:
            lines = source.read_bytes().decode("utf-8").splitlines()
        except FileNotFoundError:
            raise GateError(f"{given} not found") from None
        except UnicodeDecodeError:
            raise GateError(f"{given} is not UTF-8 text") from None
        target = receipts_path(root, gid)
        have = set(target.read_bytes().decode("utf-8").splitlines()) if target.exists() else set()
        for number, line in enumerate(lines, 1):
            if not line.strip() or line in have:
                continue
            try:
                receipt = json.loads(line)
            except json.JSONDecodeError:
                raise GateError(f"{source.name}: line {number} is not valid JSON") from None
            problem = receipt_problem(gid, receipt)
            if problem:
                raise GateError(f"{source.name}: line {number} {problem}")
            append_receipt(root, gid, receipt)
            have.add(line)
            added += 1
    print(f"{added} receipt(s) added")
    return 0


# ------------------------------------------------------------------ entry


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="gate.py", description="Ratatoskr roadmap gate")
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("status", help="every goal and its state")
    p.add_argument("-v", "--verbose", action="store_true")
    p.add_argument("--milestone")
    p.set_defaults(func=cmd_status)

    p = sub.add_parser("next", help="the next goal to work on")
    p.set_defaults(func=cmd_next)

    p = sub.add_parser("show", help="a goal's definition and receipts")
    p.add_argument("goal")
    p.set_defaults(func=cmd_show)

    p = sub.add_parser("start", help="say who is doing a goal's work, so they cannot review it")
    p.add_argument("goal")
    p.add_argument("--by")
    p.set_defaults(func=cmd_start)

    p = sub.add_parser("check", help="run a goal's command checks and record the result")
    p.add_argument("goal", nargs="?")
    p.add_argument("--milestone")
    p.add_argument("--by")
    p.add_argument("--allow-dirty", action="store_true")
    p.set_defaults(func=cmd_check)

    p = sub.add_parser("attest", help="record evidence for a manual check")
    p.add_argument("goal")
    p.add_argument("check")
    p.add_argument("--evidence", required=True)
    p.add_argument("--by")
    p.set_defaults(func=cmd_attest)

    p = sub.add_parser("review", help="record an independent review")
    p.add_argument("goal")
    p.add_argument("--base", required=True)
    p.add_argument("--verdict", required=True, choices=("approve", "changes"))
    p.add_argument("--findings")
    p.add_argument("--method")
    p.add_argument("--by")
    p.set_defaults(func=cmd_review)

    p = sub.add_parser("close", help="close a goal whose gate holds")
    p.add_argument("goal")
    p.add_argument("--by")
    p.set_defaults(func=cmd_close)

    p = sub.add_parser("verify", help="exit 0 only if the goals are done and still pass at this commit")
    p.add_argument("--milestone")
    p.add_argument("--exclude", action="append")
    p.set_defaults(func=cmd_verify)

    p = sub.add_parser("lint", help="validate the plan")
    p.add_argument("--no-drafts-in", metavar="MILESTONE")
    p.set_defaults(func=cmd_lint)

    p = sub.add_parser("audit", help="exit 0 only if no receipt was ever edited or removed")
    p.set_defaults(func=cmd_audit)

    p = sub.add_parser("import-receipts", help="add receipts recorded elsewhere, losing none")
    p.add_argument("files", nargs="+", metavar="GOAL.jsonl")
    p.set_defaults(func=cmd_import_receipts)
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    try:
        root = repo_root()
        plan = load_plan(root)
        if args.func is cmd_lint:
            return cmd_lint(root, plan, args)
        problems = lint(root, plan)
        if problems:
            raise GateError("the plan is invalid:\n  " + "\n  ".join(problems))
        return args.func(root, plan, args)
    except GateError as err:
        print(f"gate: {err}", file=sys.stderr)
        return 2
    except KeyboardInterrupt:
        print("gate: interrupted", file=sys.stderr)
        return 130


if __name__ == "__main__":
    sys.exit(main())
