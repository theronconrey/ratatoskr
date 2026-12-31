# Ratatoskr

## What this is

A collaboration and mail server in Rust: Google Wave's features, built with the
simple agent framework and easy interface of Novell's Hula mail server,
targeting Fedora Server 45. The binary is `toskr`. The project is in milestone
one: `python3 scripts/gate.py status` says which goals are done.

## Roadmap and gates (read first)

Work is planned as small goals with measurable checks in
`docs/roadmap/plan.toml`. Follow `docs/roadmap/PROCESS.md`:

- `python3 scripts/gate.py next` picks a goal. Its checks are the spec.
- Record check, attest and review receipts with `scripts/gate.py`. Close a
  goal only when its gate holds.
- A review must come from a different person or agent than the implementer.
- Start every commit subject with the goal id, for example `G0.1: ...`.
- Never weaken a check to make code pass. Changing a check is a plan change
  with its own commit and the owner's approval.

Branches: work on `main`. Never squash, rebase pushed work or force-push;
receipts depend on commit ancestry.

## Owner override in force (2026-12-17)

To keep moving, the owner deferred independent reviews and their own sign-off
on the licence and the editing engine until before the first release. Until
milestone `MR` (release readiness) closes:

- Goals are marked `review = "none"`. Command checks and manual checks still
  apply in full.
- The licence is **Apache-2.0** and the engine **Loro**: the owner decided both
  on 2026-12-31. Do not add AGPL or other copyleft dependencies.
- Nothing is published or released, with one exception the owner made on
  2026-12-31: **0.1.0, an early preview**, with its image public in GitHub's
  registry. Goal `R.6` is its exit gate and needs the owner's word to publish.
  Email participants (`G1.9a` to `G1.9d`) are for 0.2.0.

The deferred work is goals `R.1` to `R.4` in `docs/roadmap/plan.toml`. The same
milestone holds `R.5` (limits on work and mail), `R.6` (the 0.1.0 preview) and
its exit gate `R.GATE`.

## Owner decisions

`docs/roadmap/decisions/` holds the choices only the owner makes. Do not mark
one decided, change the `LICENSE`, or attest an `owner` check on the owner's
behalf. Record a recommendation and ask.

## Background

- `docs/foundations.md`: what Wave and Hula did, the Fedora 45 target, the
  Rust ecosystem, and the decisions to make first.
- `docs/feature-checklist.csv`: the 53 hosted Wave features and their phase.
- `docs/research/`: research notes with sources.

Hula, Bongo, Apache Wave and hollerback are references for design and
process. Do not copy code from them into this repository.

## Commands

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
python3 scripts/gate.py status -v
python3 -m unittest discover -s scripts -p 'test_gate.py'
```
