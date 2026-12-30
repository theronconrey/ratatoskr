<p align="center">
  <img src="docs/assets/ratatoskr-logo.png" alt="Ratatoskr logo: a red squirrel holding a speech bubble under the northern lights" width="220">
</p>

# Ratatoskr

A collaboration and mail server in Rust: the features of Google Wave, built with the simple agent framework and easy interface of Novell's Hula mail server, targeting Fedora Server.

In Norse myth, Ratatoskr is the squirrel that runs the length of the world tree carrying messages between the eagle at its crown and the serpent at its root.

## Status

Milestone one, in progress. The server stores waves in one SQLite file, syncs them live over WebSocket and serves a web client from its own binary: two people can edit one wave together, with threads, read state and formatting. Playback, search, email and packaging for Fedora are still to come. `docs/roadmap/plan.toml` has the goals, and `python3 scripts/gate.py status` says which are done.

Two owner decisions shape everything that follows. Both are provisional: work proceeds on Apache-2.0 and Loro, and the owner confirms or changes them before the first release. Independent reviews are deferred to the same point. Until then nothing is published.

1. **Licence.** AGPL allows building on the Stalwart mail server. A permissive licence means writing the mail session logic in this project on top of permissively licensed crates. See [docs/roadmap/decisions/licence.md](docs/roadmap/decisions/licence.md).
2. **Editing engine.** A CRDT (Loro is the current recommendation) or a port of Wave's operational transformation. See [docs/roadmap/decisions/editing-engine.md](docs/roadmap/decisions/editing-engine.md).

## Trying it

Nothing is released and nothing here is ready to be opened to a network. To
try the server on your own machine, with Rust 1.97 or later:

```bash
cargo build --release -p toskr
TOSKR_PASSWORD='a password' target/release/toskr account add \
    --store toskr.sqlite --domain example.org ada@example.org Ada
TOSKR_PASSWORD='another' target/release/toskr account add \
    --store toskr.sqlite --domain example.org bob@example.org Bob
target/release/toskr serve --store toskr.sqlite --domain example.org
```

Then open <http://127.0.0.1:8080/> in two browsers, or one browser and a
private window, sign in as each account, start a wave as one and add the
other to it. The web client is inside the binary: there is nothing else to
install. The server speaks plain HTTP and listens on this machine only
unless told otherwise.

The History button on an open wave steps back and forward through
everything that has happened to it, and returns to the wave as it is now.

The box above the list of waves searches your waves as you type, and the
list under it keeps your contacts. The search index is the file beside the
store with `.search` added to its name. It holds nothing the store does not:
delete it while the server is stopped and the server builds it again when it
starts, or run `toskr search rebuild --store toskr.sqlite --domain example.org`.

Under Notifications each person chooses whether to be told by email about
changes to their waves: never, as they happen, hourly or daily. Sending
that mail needs a relay, a signing key and a DNS record:
`docs/operations/notification-mail.md` has the steps.

The server limits failed sign-ins, requests, updates, connections and mail:
`docs/operations/limits.md` says how much, and how to change it. If the
server is behind a reverse proxy, name the proxy with `--trusted-proxy`.

`crates/toskr-server/web-test/two-browsers.mjs` drives the same check with
two headless Chrome instances, if you have Node 22 or later and Chrome.
`playback.mjs` beside it drives the history, and `search.mjs` search and
contacts.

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
