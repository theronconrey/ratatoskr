# Editing engine

Status: decided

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

**2026-12-26, evidence to weigh at sign-off (R.2).** The federation model now
proposed gives each wavelet one home server that orders and gates every
change. Two sources bear on whether a CRDT is the right engine under that
model. Both are in section 3 of
[`docs/research/design_reference_for_four_gaps.md`](../../research/design_reference_for_four_gaps.md).

- Matthew Weidner's 2024 survey of central-server collaboration calls a
  literal CRDT or OT "likely overkill" when a server validates and orders
  each operation, and treats them as optimisations of server reconciliation.
- Loro's own team wrote that loading documents on the server to compare
  versions proved too costly on their first backend, and that their
  production service handles bytes only. Ratatoskr's hub loads every open
  wavelet's document.

What Loro still provides here: editing while offline, history and playback
from the engine, stable anchors for inline replies, and updates that can be
relayed between servers without transformation. A CRDT also merges and cannot
reject, so anything that must be refused has to be refused before import.

**2026-12-31, decided: Loro.** The owner confirmed it before the 0.1.0
preview, with the notes above on record: live editing, playback, search and
notifications all run on it, and replacing it would mean building most of
milestone one again.
