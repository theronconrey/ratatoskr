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
    python3 scripts/gate.py check G0.1            (or: check --milestone M0)
    python3 scripts/gate.py attest G0.4 owner --evidence "..."
    python3 scripts/gate.py review G0.2 --base SHA --verdict approve --findings f.json
    python3 scripts/gate.py close G0.1
    python3 scripts/gate.py verify --milestone M0 [--exclude G0.GATE]
    python3 scripts/gate.py lint [--no-drafts-in M1]

Exit codes: 0 success, 1 a check or verification failed, 2 the request could
not be carried out (bad plan, dirty tree, rule refused).

The rules are described in docs/roadmap/PROCESS.md.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import re
import signal
import subprocess
import sys
import time
import tomllib
from pathlib import Path

PLAN = "docs/roadmap/plan.toml"
RECEIPTS = "docs/roadmap/receipts"
TAIL_LINES = 40
DEFAULT_TIMEOUT = 900
KILL_GRACE = 5
MILESTONE_STATUS = ("planned", "active", "done", "parked")
REVIEW_MODES = ("independent", "none")
SEVERITIES = ("critical", "high", "medium", "low", "nit")
RESOLUTIONS = ("open", "fixed", "waived", "deferred")
MUST_FIX = ("critical", "high")
ID_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.-]*$")
WORKABLE = ("todo", "in-progress", "stale", "ready")


class GateError(Exception):
    """The request cannot be carried out. Reported on stderr with exit 2."""


# ------------------------------------------------------------------ git


def git(root: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess:
    proc = subprocess.run(["git", *args], cwd=root, capture_output=True, text=True)
    if check and proc.returncode != 0:
        raise GateError(f"git {' '.join(args)} failed: {proc.stderr.strip()}")
    return proc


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
    """Changed or untracked paths, leaving out the receipts directory."""
    out = git(root, "status", "--porcelain", "--untracked-files=all").stdout
    paths = []
    for line in out.splitlines():
        path = line[3:]
        if " -> " in path:
            path = path.split(" -> ", 1)[1]
        path = path.strip('"')
        if path.startswith(RECEIPTS + "/"):
            continue
        paths.append(path)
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
    try:
        return tomllib.loads(text)
    except tomllib.TOMLDecodeError as err:
        raise GateError(f"{PLAN} is not valid TOML: {err}") from None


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


def lint(root: Path, plan: dict, no_drafts_in: str | None = None) -> list[str]:
    """Every problem found in the plan, as readable lines. Empty means valid."""
    milestones = _tables(plan, "milestone")
    goals = _tables(plan, "goal")
    if milestones is None:
        return ["[[milestone]] entries must be an array of tables"]
    if goals is None:
        return ["[[goal]] entries must be an array of tables"]

    problems: list[str] = []
    milestone_ids: set[str] = set()
    for m in milestones:
        mid = m.get("id")
        if not isinstance(mid, str) or not ID_RE.match(mid):
            problems.append(f"milestone id {mid!r} is missing or malformed")
            continue
        if mid in milestone_ids:
            problems.append(f"milestone {mid} is defined twice")
        milestone_ids.add(mid)
        if not _text(m.get("title")):
            problems.append(f"milestone {mid} has no title")
        if m.get("status") not in MILESTONE_STATUS:
            problems.append(f"milestone {mid}: status must be one of {', '.join(MILESTONE_STATUS)}")

    by_id: dict[str, dict] = {}
    for g in goals:
        gid = g.get("id")
        if not isinstance(gid, str) or not ID_RE.match(gid):
            problems.append(f"goal id {gid!r} is missing or malformed")
            continue
        if gid in by_id:
            problems.append(f"goal {gid} is defined twice")
        by_id[gid] = g

    for gid, g in by_id.items():
        if g.get("milestone") not in milestone_ids:
            problems.append(f"{gid}: milestone {g.get('milestone')!r} is not defined")
        for key in ("title", "outcome"):
            if not _text(g.get(key)):
                problems.append(f"{gid}: {key} is missing")
        if g.get("review", "independent") not in REVIEW_MODES:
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
            if not isinstance(cid, str) or not ID_RE.match(cid):
                problems.append(f"{gid}: check id {cid!r} is missing or malformed")
                continue
            if cid in seen:
                problems.append(f"{gid}: check {cid} is defined twice")
            seen.add(cid)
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
                if isinstance(timeout, bool) or not isinstance(timeout, (int, float)) or timeout <= 0:
                    problems.append(f"{gid}/{cid}: timeout must be a positive number of seconds")
            elif kind == "manual":
                if "run" in c:
                    problems.append(f"{gid}/{cid}: a manual check has no run")
            else:
                problems.append(f"{gid}/{cid}: kind must be cmd or manual")

        if checks and not is_dropped(g):
            paths = g.get("paths")
            if not isinstance(paths, list) or not paths or not all(_text(p) for p in paths):
                problems.append(f"{gid}: paths must be a non-empty list of path strings")
                g["paths"] = []
            elif not _closed(root, gid):
                for path in paths:
                    if not is_tracked(root, path):
                        problems.append(f"{gid}: path {path!r} matches no tracked file")

    problems.extend(_cycles(by_id))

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


def read_receipts(root: Path, gid: str) -> list[dict]:
    path = receipts_path(root, gid)
    if not path.exists():
        return []
    receipts = []
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip():
            continue
        try:
            receipt = json.loads(line)
        except json.JSONDecodeError:
            raise GateError(f"{path.name}: line {number} is not valid JSON") from None
        if not isinstance(receipt, dict):
            raise GateError(f"{path.name}: line {number} is not a JSON object")
        receipts.append(receipt)
    return receipts


def append_receipt(root: Path, gid: str, receipt: dict) -> None:
    path = receipts_path(root, gid)
    path.parent.mkdir(parents=True, exist_ok=True)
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
        return "it was recorded with uncommitted changes"
    sha = receipt.get(key)
    if not descends(root, sha, head):
        return "HEAD does not descend from the commit it was recorded at"
    if paths_changed(root, sha, head, goal):
        return "the goal's paths have changed since"
    return ""


# ------------------------------------------------------------------ state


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
    if any(r.get("type") == "close" and descends(root, r.get("sha"), head) for r in receipts):
        result["state"] = "done"
        return result

    reasons: list[str] = result["reasons"]
    stale = False
    check_receipts = [r for r in receipts if r.get("type") == "check"]

    cmd_checks = checks_of(goal, "cmd")
    if cmd_checks:
        if not check_receipts:
            reasons.append("checks have not been run")
        else:
            last = check_receipts[-1]
            why = freshness(root, last, goal, head)
            if why:
                stale = True
                reasons.append(f"the last check run is stale: {why}")
            else:
                recorded = {
                    c.get("id"): c for c in last.get("checks", []) if isinstance(c, dict)
                }
                for check in cmd_checks:
                    got = recorded.get(check["id"])
                    if (
                        got is None
                        or got.get("run") != check["run"]
                        or got.get("expect_exit") != check.get("expect_exit", 0)
                    ):
                        stale = True
                        reasons.append(f"check {check['id']} was added or changed since the last run")
                    elif not got.get("pass"):
                        reasons.append(f"check {check['id']} failed")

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

    if needs_review(goal):
        reviews = [r for r in receipts if r.get("type") == "review"]
        if not reviews:
            reasons.append("no review recorded")
        else:
            last = reviews[-1]
            checkers = {same_person(r.get("actor")) for r in check_receipts}
            if last.get("verdict") != "approve":
                reasons.append("the latest review asks for changes")
            else:
                why = freshness(root, last, goal, head, key="head")
                if why:
                    stale = True
                    reasons.append(f"the approving review is stale: {why}")
                if same_person(last.get("actor")) in checkers:
                    reasons.append("the reviewer also ran this goal's checks")

    for dep in goal.get("depends", []):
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


def run_command(root: Path, command: str, timeout: float) -> tuple[int, str, bool]:
    """Run one check in its own process group. Returns exit code, output, timed out."""
    proc = subprocess.Popen(
        ["bash", "-c", command],
        cwd=root,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        stdin=subprocess.DEVNULL,
        start_new_session=True,
    )
    timed_out = False
    try:
        raw, _ = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        timed_out = True
        _stop(proc, signal.SIGTERM)
        try:
            raw, _ = proc.communicate(timeout=KILL_GRACE)
        except subprocess.TimeoutExpired:
            _stop(proc, signal.SIGKILL)
            raw, _ = proc.communicate()
    return proc.returncode, raw.decode("utf-8", "replace"), timed_out


def run_goal_checks(root: Path, goal: dict, who: str, allow_dirty: bool) -> dict:
    dirty = bool(uncommitted(root))
    if dirty and not allow_dirty:
        require_clean(root)
    results = []
    for check in checks_of(goal, "cmd"):
        expect = check.get("expect_exit", 0)
        started = time.monotonic()
        code, output, timed_out = run_command(
            root, check["run"], check.get("timeout", DEFAULT_TIMEOUT)
        )
        passed = (code == expect) and not timed_out
        lines = output.splitlines()
        results.append(
            {
                "id": check["id"],
                "run": check["run"],
                "expect_exit": expect,
                "exit": code,
                "timed_out": timed_out,
                "pass": passed,
                "seconds": round(time.monotonic() - started, 2),
                "output_sha256": hashlib.sha256(output.encode("utf-8")).hexdigest(),
                "tail": "\n".join(lines[-TAIL_LINES:]),
            }
        )
        note = "timed out" if timed_out else f"exit {code}"
        print(f"  {'pass' if passed else 'FAIL'}  {check['id']}  ({note})")
        if not passed and lines:
            print("        " + "\n        ".join(lines[-8:]))
    receipt = {
        "type": "check",
        "goal": goal["id"],
        "actor": who,
        "sha": head_commit(root),
        "dirty": dirty,
        "ts": timestamp(),
        "pass": all(r["pass"] for r in results),
        "checks": results,
    }
    append_receipt(root, goal["id"], receipt)
    return receipt


def _runnable(goal: dict) -> None:
    if is_dropped(goal):
        raise GateError(f"{goal['id']} is dropped")
    if is_draft(goal):
        raise GateError(f"{goal['id']} is a draft: give it checks before working on it")


def cmd_check(root: Path, plan: dict, args: argparse.Namespace) -> int:
    who = actor_name(root, args.by)
    if args.milestone:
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
        if receipt["dirty"]:
            print("  note: recorded with uncommitted changes, so this run does not count")
    return 1 if failed else 0


def cmd_attest(root: Path, plan: dict, args: argparse.Namespace) -> int:
    goal = get_goal(plan, args.goal)
    _runnable(goal)
    manual = {c["id"] for c in checks_of(goal, "manual")}
    if args.check not in manual:
        raise GateError(f"{args.goal} has no manual check named {args.check}")
    if not _text(args.evidence):
        raise GateError("evidence is required: say what was observed")
    require_clean(root)
    append_receipt(
        root,
        goal["id"],
        {
            "type": "attest",
            "goal": goal["id"],
            "check": args.check,
            "actor": actor_name(root, args.by),
            "evidence": args.evidence.strip(),
            "sha": head_commit(root),
            "dirty": False,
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

    resolved = git(root, "rev-parse", "--verify", f"{args.base}^{{commit}}", check=False)
    if resolved.returncode != 0:
        raise GateError(f"--base {args.base} is not a commit")
    base = resolved.stdout.strip()
    if not descends(root, base, head):
        raise GateError("--base must be an ancestor of HEAD")
    diff = git(root, "diff", base, head).stdout
    if not diff.strip():
        raise GateError("there is nothing to review: the diff from --base to HEAD is empty")

    checkers = {
        same_person(r.get("actor"))
        for r in read_receipts(root, goal["id"])
        if r.get("type") == "check"
    }
    if same_person(who) in checkers:
        raise GateError(f"{who} ran this goal's checks and cannot also review it")

    findings: object = []
    if args.findings:
        try:
            findings = json.loads(Path(args.findings).read_text(encoding="utf-8"))
        except FileNotFoundError:
            raise GateError(f"findings file {args.findings} not found") from None
        except json.JSONDecodeError as err:
            raise GateError(f"findings file is not valid JSON: {err}") from None
    problems = validate_findings(findings, args.verdict)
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
            "diff_sha256": hashlib.sha256(diff.encode("utf-8")).hexdigest(),
            "findings": findings,
            "method": args.method or "",
            "dirty": False,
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
        print(f"check {check['id']} ({kind}): {check['desc']}")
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
            if r.get("dirty"):
                detail += " (uncommitted changes)"
        elif kind == "attest":
            detail = f"{r.get('check')}: {r.get('evidence')}"
        elif kind == "review":
            detail = f"{r.get('verdict')}, {len(r.get('findings') or [])} finding(s)"
        commit = str(r.get("sha") or r.get("head") or "")[:10]
        print(f"  {r.get('ts')}  {kind:<7} {commit:<10} {r.get('actor')}  {detail}")
    return 0


def cmd_verify(root: Path, plan: dict, args: argparse.Namespace) -> int:
    head = head_commit(root)
    excluded = set(args.exclude or [])
    cache: dict = {}
    failures: list[str] = []
    for goal in _selected(plan, args.milestone):
        gid = goal["id"]
        if gid in excluded:
            continue
        if args.milestone is None and is_draft(goal):
            continue
        state = evaluate(root, plan, gid, head, cache)["state"]
        if state == "dropped":
            continue
        if state != "done":
            failures.append(f"{gid} is {state}, not done")
            continue
        runs = [r for r in read_receipts(root, gid) if r.get("type") == "check"]
        if runs and not runs[-1].get("pass"):
            failures.append(f"{gid} is closed but its latest check run failed")
    for line in failures:
        print(line)
    if failures:
        return 1
    print("verified")
    return 0


def cmd_lint(root: Path, plan: dict, args: argparse.Namespace) -> int:
    problems = lint(root, plan, args.no_drafts_in)
    for line in problems:
        print(line, file=sys.stderr)
    if problems:
        return 2
    print("plan is valid")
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

    p = sub.add_parser("verify", help="exit 0 only if the goals are done and none regressed")
    p.add_argument("--milestone")
    p.add_argument("--exclude", action="append")
    p.set_defaults(func=cmd_verify)

    p = sub.add_parser("lint", help="validate the plan")
    p.add_argument("--no-drafts-in", metavar="MILESTONE")
    p.set_defaults(func=cmd_lint)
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


if __name__ == "__main__":
    sys.exit(main())
