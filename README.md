<p align="center">
  <img src="docs/assets/ratatoskr-logo.png" alt="Ratatoskr logo: a red squirrel holding a speech bubble under the northern lights" width="220">
</p>

# Ratatoskr

The goal is a collaboration server in Rust with the features of Google Wave and the ease of Novell's Hula mail server: one binary, one setup command, one file of data. It targets Fedora Server. Multi user, multi agent.


In Norse myth, Ratatoskr is the squirrel that runs the length of the world tree carrying messages between the eagle at its crown and the serpent at its root.

## Status: early preview

**0.1.0 is an early preview.** It is for trying out, with people you trust, on your own machine or a private network. It is not ready for the open internet or for anything you cannot afford to lose, and later versions may change anything. What is missing is under [Known limitations](#known-limitations).

What works today:

- **Waves, live.** Several people edit one wave at once in the browser and see each other's text and cursors as they type.
- **Threads.** Replies under a message or inline at a point in its text, with bold, italic and links.
- **Who may do what.** People are added to a wave and removed from it, with full or read-only access.
- **Playback.** Step through everything that has happened to a wave.
- **Search and contacts.** Results as you type, across the waves you are in.
- **Unread state** for each message, and optional notifications by email.
- **Easy to run.** One container under systemd, SQLite inside, no other services.

![A wave open in the web client: the list of waves on the left, a conversation with replies on the right](docs/assets/web-client.png)

## Try it on your machine

With Rust 1.97 or later and a C compiler:

```bash
cargo build --release -p toskr
TOSKR_PASSWORD='a password' target/release/toskr account add \
    --store toskr.sqlite --domain example.org ada@example.org Ada
TOSKR_PASSWORD='another' target/release/toskr account add \
    --store toskr.sqlite --domain example.org bob@example.org Bob
target/release/toskr serve --store toskr.sqlite --domain example.org
```

Open <http://127.0.0.1:8080/> in two browsers, or one browser and a private window. Sign in as each account, start a wave as one and add the other to it.

## Install it on Fedora Server 45

[docs/operations/install.md](docs/operations/install.md) sets it up as a systemd service from the image `ghcr.io/theronconrey/ratatoskr`. To hand the work to an AI agent with a shell on the host, give it [the runbook](docs/operations/install-runbook-for-agents.md): the same steps, with a check after each.

More for whoever runs it: [limits on use](docs/operations/limits.md) and [notification mail](docs/operations/notification-mail.md).

## Known limitations

- **No TLS.** The server speaks plain HTTP. Anything beyond a private network needs a reverse proxy that adds TLS in front of it.
- **Passwords cross the network in the clear** without that proxy, each time a page signs in or reconnects. The server accepts any password, however short: choose long ones.
- **Accounts are made at the command line.** There is no sign-up, no password change or reset, and no way to delete an account yet.
- **Nothing is deleted for good.** A deleted message stays in the wave's history, a wave itself cannot be deleted, and someone added to a wave can play back everything said before they came.
- **The data on disk is not encrypted.** The data directory, and every copy of it, holds everything written and the password hashes. Keep it readable by its owner alone.
- **Notification mail has not been tried with a real provider.** It is tested only against the tests' own mail server.
- **No participants by email.** Only people with an account on the server can take part in a wave. Email participants are planned for 0.2.0.
- **Give accounts only to people you trust.** What an account may ask for is limited, but not how much it may store in all, and someone with a program of their own can send changes that damage a conversation they take part in.
- **No private replies, attachments, robots, agent interface or federation yet.** They are later milestones in [the plan](docs/roadmap/plan.toml).
- **Reviewed by AI agents, not yet by people.** An agent that did not write the code has reviewed it in three rounds. Nothing it rated medium or higher is known to be open; the smaller findings are in the plan's backlog.
- **Back up by stopping.** Copy the data directory while the server is stopped; there is no online backup.
- **x86_64 only** for the published image, and tried on Fedora Server 45 only.

## How work is done

Work is planned as small goals with measurable checks, and a goal is closed only when a gate tool has recorded receipts for it. Start with [docs/roadmap/PROCESS.md](docs/roadmap/PROCESS.md).

```bash
python3 scripts/gate.py status -v   # every goal and what it is waiting on
python3 scripts/gate.py next        # the next goal to work on
```

## What is here

| Path | Contents |
|---|---|
| [crates/toskr](crates/toskr) | The binary: setup, accounts, and starting the server |
| [crates/toskr-server](crates/toskr-server) | The live protocol over WebSocket, and the web client in `web/` |
| [crates/toskr-wave](crates/toskr-wave) | The wave model: conversations, history, read state, access |
| [crates/toskr-store](crates/toskr-store) | The SQLite store and the search index |
| [crates/toskr-mail](crates/toskr-mail) | Notification mail: when, what, signing and delivery |
| [deploy](deploy) | The container image and the systemd unit |
| [docs/roadmap/plan.toml](docs/roadmap/plan.toml) | The plan: milestones, goals and their checks |
| [scripts/gate.py](scripts/gate.py) | The gate tool that records and verifies receipts |
| [docs/foundations.md](docs/foundations.md) | The foundations report: what the Wave and Hula code does, the Fedora 45 target, the Rust ecosystem, and the decisions to make first |
| [docs/feature-checklist.csv](docs/feature-checklist.csv) | 53 features of Google's hosted Wave service, with a proposed build phase, whether open-source Wave had each one, and code to lean on |
| [docs/research/](docs/research/) | The research notes, with sources |

## Where it is going

- Wave's live threaded documents, with history playback and robots as participants
- Email throughout: notifications, and participants who are plain email addresses
- AI agents as first-class participants, reached through MCP and an event stream
- Hula's ease of operation: one binary, one setup command, no external database

## Known gaps in the research

- The original Hula and Bongo C source has not been located. The `bongo-project/bongo` repository on GitHub now holds a 2026 Go rewrite.
- Whether open-source Wave in a Box included history playback is unconfirmed.

## Contributing, security, licence

- [CONTRIBUTING.md](CONTRIBUTING.md) says how to propose a change.
- [SECURITY.md](SECURITY.md) says how to report a vulnerability in private.
- Ratatoskr is under the [Apache License 2.0](LICENSE). The software it is built from has its own licences, in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).

Most of the code was written by AI agents (Anthropic's Claude) under the owner's direction, through the gate described above; the commit history shows it. Google Wave, Apache Wave, Hula and Bongo are references for its design. None of their code is used, and none of them is connected with this project.
