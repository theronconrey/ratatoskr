# How work gets done

This is the working agreement for anyone changing Ratatoskr, person or agent.
The plan is [`plan.toml`](plan.toml). The tool that enforces it is
[`scripts/gate.py`](../../scripts/gate.py). The research behind the plan is
[`docs/foundations.md`](../foundations.md).

The idea: a claim that something is done is backed by a receipt that someone
else can re-check, tied to an exact commit. The process is modelled on the one
used in the hollerback project; the tool here was written for Ratatoskr.

## Terms

| Term | Meaning |
|---|---|
| **Goal** | One small change with a single outcome, sized for one sitting and one review. Split a goal that needs more than about 400 changed lines. |
| **Check** | A measurable condition on a goal. A `cmd` check is a shell command that passes on an expected exit code. A `manual` check is something only a person or a live system can show, and needs written evidence. |
| **Draft** | A goal with an outcome but no checks yet. The gate refuses to work on it. |
| **Receipt** | One JSON line in `receipts/<goal>.jsonl`, appended by `gate.py`: `check`, `attest`, `review` or `close`. Receipts are never edited or deleted. |
| **Stale** | A receipt stops counting when it was recorded with uncommitted changes, when HEAD no longer descends from its commit, when the goal's `paths` have changed since, or when the check it ran has been changed in the plan. |
| **Gate** | What closing a goal requires: every command check passed, every manual check attested, an independent review approved, none of it stale, and every dependency done. |
| **Milestone** | A group of goals ending in an exit goal (`G<n>.GATE`) that re-checks all of them. |

Goal state is derived from receipts and the plan:

```
draft -> todo -> in-progress -> ready -> done
                     ^            |
                     +-- stale ---+      blocked = a dependency is not done
                                         dropped = set in plan.toml with a reason
```

Once closed, a goal stays done even when later goals change the same files.
Regressions are caught by re-running checks at the milestone gate.

## Roles

- **Owner**: approves plan changes, makes the decisions recorded under
  `decisions/`, and attests the manual checks only a person can do.
- **Implementer**: whoever writes the change for a goal. They say so with
  `gate.py start` before the work begins.
- **Reviewer**: a different person or agent with fresh context, given the diff
  and the goal, not the implementer's explanation. The gate rejects a reviewer
  whose name matches anyone who started that goal's work or ran its checks,
  and takes no review of a goal nobody has started. Names are compared
  ignoring case and spacing.

Identify yourself with `--by` or the `GATE_ACTOR` environment variable, for
example `GATE_ACTOR=claude:implementer`.

## The loop for one goal

1. **Pick.** `python3 scripts/gate.py next` names the next goal.
   `python3 scripts/gate.py show <goal>` prints its outcome, checks and
   history. Say that the work is yours, which also records where it began:
   `GATE_ACTOR=<you> python3 scripts/gate.py start <goal>`. Note the current
   commit as the review base: `BASE=$(git rev-parse HEAD)`. A review's base
   may be that commit or an earlier one, not a later one.
2. **Read the checks first.** They are the spec. If a check names a test that
   does not exist, write that test first and watch it fail.
3. **Implement.** Commit in small steps, each subject starting with the goal
   id: `G1.3: open and submit over WebSocket`.
4. **Check.** With everything committed:
   `GATE_ACTOR=<you> python3 scripts/gate.py check <goal>`. Each run appends a
   receipt with the commit, exit codes, the last lines of output and a hash of
   the full output. Failed runs stay in the log. A run vouches for the commit
   it began at: if a commit is made or a file changes while the checks run,
   the run is recorded and does not count.
5. **Attest manual checks**, or ask the owner to:
   `python3 scripts/gate.py attest <goal> <check> --evidence "what was seen"`.
   Evidence says what was observed, with a time, a URL or a log line. A
   manual check that says `by = "owner"` is attested only under that name
   (`--by owner` or `--by owner:<who>`), by them or at their word.
6. **Review.** Give a fresh reviewer the goal id and `git diff $BASE..HEAD`.
   The reviewer writes findings to a JSON file and records them:

   ```
   python3 scripts/gate.py review <goal> --base $BASE --verdict changes \
       --findings findings.json --method "how it was reviewed" --by <reviewer>
   ```

   Fix, re-run step 4, and repeat until the verdict is `approve`. Every round
   is its own receipt. An approval answers for every finding any earlier
   round raised: it lists each again with how it ended, and none as less
   severe than it was first recorded. A closed goal takes no more reviews;
   what is found later needs a goal of its own.
7. **Close.** `python3 scripts/gate.py close <goal>`, then commit the
   receipts: `git add docs/roadmap/receipts && git commit -m "G1.3: receipts"`.

Files under `docs/roadmap/receipts/` do not count as uncommitted changes, so
recording a receipt never invalidates it.

Every receipt carries a digest of what the plan asked of the goal when it was
recorded: its paths, its checks and whether it needs a review. Change any of
those and the receipts from before stop counting, so the checks are run, the
manual checks attested and the work reviewed again. `gate.py audit` fails if
any receipt was ever edited or removed, anywhere in the history; the hosted
run does this on every push. A `close` line with no passing run before it,
or no approval where one is needed, closes nothing.

## Findings

`--findings` takes a JSON list:

```json
[
  {
    "id": "F1",
    "severity": "high",
    "file": "crates/toskr/src/main.rs",
    "line": 40,
    "summary": "unknown arguments exit 0",
    "resolution": "fixed",
    "note": "now exits 2; test anything_else_is_unknown"
  }
]
```

| Field | Rule |
|---|---|
| `severity` | `critical`, `high`, `medium`, `low` or `nit` |
| `resolution` | `open`, `fixed`, `waived` or `deferred` |
| approve | refused while any finding is `open` |
| `critical`, `high` | must be `fixed`; they cannot be waived or deferred |
| `waived` | needs a `note` saying why it is acceptable; the owner's call |
| `deferred` | needs a `note` and a `ref`: the goal or issue that will handle it |

## Milestone exit

Each milestone ends with `G<n>.GATE`:

```
python3 scripts/gate.py check --milestone M1      # regression sweep
python3 scripts/gate.py verify --milestone M1 --exclude G1.GATE
```

`verify` fails if a goal is not closed, or if a closed goal has no clean,
passing run of its checks, as the plan has them now, that still counts at the
commit being verified. So the sweep comes first, at that commit, with nothing
uncommitted. `verify` of a milestone with no goals fails, and a milestone
cannot be marked `done` in the plan while one of its goals is open.

## Rolling the plan

Only the active milestone is fully specified. Later milestones hold drafts.

- The last ordinary goal of a milestone details the next one: drafts become
  goals with checks, using what was learned.
  `gate.py lint --no-drafts-in M<n>` must pass.
- Work discovered mid-goal goes into `[[backlog]]` or a new goal, not into the
  current goal.
- Changing a check is a plan change: its own commit, the reason in the
  message, owner approval. Never weaken a check to make code pass.
- To drop a goal, set `dropped = "<reason>"`. Its receipts stay. A dropped
  goal asks for nothing, so goals that depend on it are not held up by it.
- A goal's `paths` name every file its checks read, so that a change to any
  of them makes its receipts stale. A path may be named before it exists.
- The plan takes only the keys the tool knows. A misspelt one is refused, not
  ignored.

## Decisions

Choices that shape the project are recorded in `decisions/`, one file each,
with the options considered and the reasons. A decision is `proposed` until
the owner makes it, then `decided` with the date. A decision that changes is
recorded as a new dated entry in the same file, not rewritten.

## Override in force

On 2026-12-17 the owner chose speed over ceremony until the first release:
independent reviews and the owner's sign-off on the licence and the editing
engine are deferred. Goals carry `review = "none"`, the two decisions are
`provisional`, and the deferred work is collected in milestone `MR` (goals
`R.1` to `R.4`, with `R.5` for limits and the exit gate `R.GATE`), which must
close before anything is released, with the one exception below. Command
checks and manual checks are not relaxed.

On 2026-12-31 the owner chose to publish what works as **0.1.0, an early
preview**, before that milestone closes, and to leave email participants
(`G1.9a` to `G1.9d`) for 0.2.0. Goal `R.6` is its exit gate and holds its own
checks. The reviews that are not finished (`R.3`, `R.4`) stay open and must
close before any release that is not labelled a preview.

To end the override, remove `review = "none"` from goals not yet closed.

## Where checks run

Receipts are produced wherever the code is built. A check that needs crates
from the network cannot be run in a sandbox without network access, so the
hosted workflow in `.github/workflows/ci.yml` can record them instead:

- On every push, the `gate` job reads the goal id at the start of the pushed
  commit's subject (`G1.1: ...`), runs `gate.py check` for that goal as actor
  `ci:github-actions`, and offers the goal's receipt file as an artifact named
  `receipts-<goal>`. Subjects ending in `: receipts` are skipped.
- Whoever closes the goal downloads that file to somewhere else and adds its
  receipts to the goal's own, which keeps any recorded here since
  (`gh run download <run> -n receipts-<goal> -D /tmp/from-ci` then
  `gate.py import-receipts /tmp/from-ci/<goal>.jsonl`),
  runs `gate.py close`, and commits the receipts. The receipt is tied to the
  commit the job ran at, so it goes stale like any other.
- When `Cargo.lock` is out of date, the `lockfile` job writes it, offers it as
  an artifact named `Cargo.lock`, and fails. Commit that file and push again.

Only one goal's work should be pushed at a time, so the run that matters is
the one for the last commit of that goal.

## Branches and releases

- One trunk, `main`. Goals are worked on `main`, one at a time.
- Short-lived branches only for parallel work, merged back with a merge
  commit and deleted.
- Never rewrite gated history: no squash merges, no rebasing pushed work, no
  force-pushes. A receipt counts only while HEAD descends from its commit.
- Releases are annotated tags on `main`, made after a milestone gate closes
  and the version is bumped. A preview is tagged after its own exit goal
  closes (`R.6` for 0.1.0).

## Commands

```
python3 scripts/gate.py status [-v] [--milestone M0]
python3 scripts/gate.py next
python3 scripts/gate.py show <goal>
python3 scripts/gate.py start <goal> [--by NAME]
python3 scripts/gate.py check <goal> | --milestone M0   [--by NAME] [--allow-dirty]
python3 scripts/gate.py attest <goal> <check> --evidence TEXT [--by NAME]
python3 scripts/gate.py review <goal> --base SHA --verdict approve|changes [--findings FILE] [--method TEXT] [--by NAME]
python3 scripts/gate.py close <goal> [--by NAME]
python3 scripts/gate.py verify [--milestone M0] [--exclude GOAL]
python3 scripts/gate.py lint [--no-drafts-in M1]
python3 scripts/gate.py audit
python3 scripts/gate.py import-receipts <file>...
```

`--allow-dirty` is for quick iteration; a run recorded that way never counts.
The plan is validated before every command. Exit codes: 0 success, 1 a check
or verification failed, 2 the request was refused, 130 interrupted (a run
that was interrupted is recorded as failed). Checks are run without the
caller's `BASH_ENV` and `ENV`.

The tool uses only the Python standard library (3.11 or later). Its tests:
`python3 -m unittest discover -s scripts -p 'test_gate.py'`.

## Known limits

- `review --base` may be any commit up to where the work was started. An
  older base only widens the diff under review; the resolved base is stored
  in the receipt.
- The mutation test of the gate's own rules is run by hand, not by a check.
- Actor names are self-declared. The independence rule stops an honest
  mistake, not someone set on reviewing their own work under another name;
  the same holds for who attests an owner's check.
- A process that a check starts in a session of its own cannot be stopped by
  the gate. It is not waited for.
- Goals closed before 2026-12-30 have receipts without a digest of their
  definition; for those, only a changed command is noticed, as before.
- A finding's `ref` is not looked up.
