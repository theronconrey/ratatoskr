# Federation model

Status: proposed

Owner decision, needed by goal G1.3h before the web client (G1.5) is designed.
Background and sources are in the independent review,
[`docs/reviews/2026-12-26-protocol-and-federation.md`](../../reviews/2026-12-26-protocol-and-federation.md).

## What is settled

On 2026-12-26 the owner said to assume Ratatoskr will federate over XMPP
and/or Matrix at some point. Federation itself stays in a later milestone.
Goals G1.3a to G1.3g prepare the data model for it and build none of it.

## What must be decided

### 1. Who is the authority for a wave

| Option | For | Against |
|---|---|---|
| **One home server per wave** | The home server decides who may read and write, and other servers accept only what it relays. This matches Wave's own design (a wavelet was hosted by one provider) and how access is enforced today. A CRDT cannot undo an operation once merged, so access has to be decided before merging, in one place. | The wave is unavailable for writing by remote participants while its home server is down. |
| **No single authority** | Any participating server can accept changes while others are unreachable. | Access rules must then be merged like data. Matrix's state resolution can reject an event after the fact, and Loro cannot remove an operation it has already merged. |

### 2. How live document data travels between servers

| Option | For | Against |
|---|---|---|
| **A native channel for data, with Matrix or XMPP for identity, discovery, invitations and membership** | Document updates are binary and frequent; neither protocol carries that well. The standard protocol does what it is good at. | Two things to build, and a server that speaks only Matrix or only XMPP cannot take part in waves. |
| **Everything through Matrix** | One protocol; `ruma` is MIT-licensed and current. | Events are text with a size cap (about 64 KiB), every update is stored in the room's history, and rate limits apply. Works only with batching. |
| **Everything through XMPP** | A better fit as a stream; closest to what Wave did. | No Rust server-to-server library was found; binary must be base64; Wave's own XMPP federation was regarded as complex and was never finished. |

### 3. Which of Matrix or XMPP first

The review leans to Matrix on library support, with moderate confidence, and
notes that the answer reverses if the aim is to reach existing XMPP users.
This can wait until federation is built.

## Recommendation

One home server per wave, and a native data channel with one standard
protocol as the control plane. Choose between Matrix and XMPP later.

## Decision

Not yet made.

When it is made: record the choice and date here, change the status line to
`Status: decided`, and have the owner attest G1.3h's `owner` check.
