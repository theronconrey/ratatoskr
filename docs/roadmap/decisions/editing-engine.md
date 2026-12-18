# Editing engine

Status: proposed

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

Not yet made.

When it is made: record the choice and date here, change the status line to
`Status: decided`, revise the "Code to leverage" column of
`docs/feature-checklist.csv` if the choice is not Loro, and have the owner
attest G0.5's `owner` check.
