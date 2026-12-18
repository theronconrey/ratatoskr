<p align="center">
  <img src="docs/assets/ratatoskr-logo.png" alt="Ratatoskr logo: a red squirrel holding a speech bubble under the northern lights" width="220">
</p>

# Ratatoskr

A collaboration and mail server in Rust: the features of Google Wave, built with the simple agent framework and easy interface of Novell's Hula mail server, targeting Fedora Server.

In Norse myth, Ratatoskr is the squirrel that runs the length of the world tree carrying messages between the eagle at its crown and the serpent at its root.

## Status

Milestone zero. The workspace, the plan and the process exist; the server does not yet. The `toskr` binary only reports its version.

Two owner decisions shape everything that follows. Both are provisional: work proceeds on Apache-2.0 and Loro, and the owner confirms or changes them before the first release. Independent reviews are deferred to the same point. Until then nothing is published.

1. **Licence.** AGPL allows building on the Stalwart mail server. A permissive licence means writing the mail session logic in this project on top of permissively licensed crates. See [docs/roadmap/decisions/licence.md](docs/roadmap/decisions/licence.md).
2. **Editing engine.** A CRDT (Loro is the current recommendation) or a port of Wave's operational transformation. See [docs/roadmap/decisions/editing-engine.md](docs/roadmap/decisions/editing-engine.md).

## How work is done

Work is planned as small goals with measurable checks, and a goal is closed only when a gate tool has recorded receipts for it. Start with [docs/roadmap/PROCESS.md](docs/roadmap/PROCESS.md).

```bash
python3 scripts/gate.py status -v   # every goal and what it is waiting on
python3 scripts/gate.py next        # the next goal to work on
```

## What is here

| Path | Contents |
|---|---|
| [crates/toskr](crates/toskr) | The server binary |
| [docs/roadmap/plan.toml](docs/roadmap/plan.toml) | The plan: milestones, goals and their checks |
| [scripts/gate.py](scripts/gate.py) | The gate tool that records and verifies receipts |
| [docs/foundations.md](docs/foundations.md) | The foundations report: what the Wave and Hula code does, the Fedora 45 target, the Rust ecosystem, and the decisions to make first |
| [docs/feature-checklist.csv](docs/feature-checklist.csv) | 53 features of Google's hosted Wave service, with a proposed build phase, whether open-source Wave had each one, and code to lean on |
| [docs/research/](docs/research/) | The five sets of research notes behind the report, with sources |

The checklist's "Code to leverage" column assumes a CRDT core and permissively licensed mail crates. It needs revising if either open decision goes the other way.

## Goals

- Wave's live threaded documents, with history playback and robots as participants
- Email from the first release: notifications, and participants who are plain email addresses
- AI agents as first-class participants, reached through MCP and an event stream
- Hula's ease of operation: one binary, one setup command, no external database

## Known gaps in the research

- The original Hula and Bongo C source has not been located. The `bongo-project/bongo` repository on GitHub now holds a 2026 Go rewrite.
- Whether open-source Wave in a Box included history playback is unconfirmed.
- Fedora's SELinux and firewalld guidance could not be read from Fedora's documentation and needs checking on a real host.
