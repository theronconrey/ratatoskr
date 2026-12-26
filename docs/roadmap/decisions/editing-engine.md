# Editing engine

Status: provisional

Owner decision, needed by goal G0.5. Sources are in
[`docs/foundations.md`](../../foundations.md) and
[`docs/research/`](../../research/).

## Why it must be decided first

The engine fixes the document format on disk, the wire protocol between
browser and server, how playback works and how federation could work later.

## Options

| Option | For | Against |
|---|---|---|
| **CRDT: Loro** | Rich text and time travel through history are built in, which is most of playback. Stable encoding since 1.0. Works without a single ordering server, which keeps federation and offline use possible. MIT. | Younger editor ecosystem than Yjs. Access control moves from validating each operation to the server deciding which updates to accept. Performance figures are the vendor's own. |
| **CRDT: yrs (Yjs)** | The largest set of editor bindings. Wire-compatible with Yjs. MIT. | Playback must be built by hand with garbage collection disabled. |
| **Port Wave's OT** | Faithful to the original. Simple in concept with one authoritative server per wavelet, and the server can validate every operation against a schema. | No maintained Rust OT library, so it is written from scratch and proven with randomised testing. The need for one ordering server is what made Wave's federation complex. |

## Recommendation

Loro, because playback is a first-milestone feature and Loro provides it
directly.

## Decision

**2026-12-17, provisional: Loro.** The owner did not choose between the
options. Asked for a decision, they said: "go ahead and override for now, we
need to move, before we release we'll clean up." Work therefore proceeds on
the recommendation above.

This is not the owner's sign-off. Goal R.2 in the release-readiness
milestone holds that: the owner confirms or changes the choice, this file is
marked `Status: decided`, and the follow-up steps are done then.

If the choice changes, code written against Loro in the meantime is reworked,
and the "Code to leverage" column of `docs/feature-checklist.csv` is revised.

## Notes from use

**2026-12-26, goal G1.2.** Loro 1.21.3 is in use for the wave model. Blips
are nodes of a Loro tree, each with a rich-text container; inline-reply
anchors are Loro cursors, which follow the text through edits; the change log
is Loro's update export and snapshots are its snapshot export. Replay from the
log, snapshot plus later changes, and two writers merging all hold in tests.

Loro brings 134 further crates. All are permissively licensed except two
under the Mozilla Public License 2.0: `imbl` and `imbl-sized-chunks`. MPL-2.0
is a file-level copyleft: it covers changes to those crates' own files and
places no condition on Ratatoskr's code. It is listed here so that the
licence sign-off (R.1) and the engine sign-off (R.2) are made knowing it.
This is not legal advice.

