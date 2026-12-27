# Federation model

Status: decided

Owner decision, needed by goal G1.3j before the web client (G1.5) is designed.
Background and sources are in two independent reports: the review,
[`docs/reviews/2026-12-26-protocol-and-federation.md`](../../reviews/2026-12-26-protocol-and-federation.md),
and the validation against Wave,
[`docs/reviews/2026-12-26-wave-fidelity-validation.md`](../../reviews/2026-12-26-wave-fidelity-validation.md).

## What is settled

On 2026-12-26 the owner said to assume Ratatoskr will federate over XMPP
and/or Matrix at some point. Federation itself stays in a later milestone.
Goals G1.3a to G1.3i prepare the data model for it and build none of it.
They also restore Wave's wavelet: a wave is a container of wavelets, each
with its own participants and history.

In Wave, a participant's user-data wavelet (read state, folders and other
per-user data) was never federated: it stayed on that participant's own
server wherever the rest of the wave was hosted. Ratatoskr's `user+<address>`
wavelets follow the same rule.

## What must be decided

### 1. Who is the authority for a wavelet

| Option | For | Against |
|---|---|---|
| **One home server per wavelet** | The home server decides who may read and write that wavelet, and other servers accept only what it relays. This is Wave's own design: a wavelet was hosted by one provider, and the wavelets of one wave could be hosted by different providers. It matches how access is enforced today. A CRDT cannot undo an operation once merged, so access has to be decided before merging, in one place. | The wavelet is unavailable for writing by remote participants while its home server is down. |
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

One home server per wavelet, and a native data channel with one standard
protocol as the control plane. The validation recommended per wavelet over
the review's per wave, to match Wave. Choose between Matrix and XMPP later.

## Decision

**2026-12-26, decided by the owner.**

1. **Each wavelet has one home server, which is its access authority.** Other
   servers accept only what the home server relays.
2. **Live document data travels over a native server-to-server channel, and
   one standard protocol, Matrix or XMPP, carries identity, discovery,
   invitations and membership.**

The owner was asked whether each wavelet should have one home server as its
access authority, and whether live document data should travel over a native
channel with Matrix or XMPP handling identity and membership, with "yes to
both" recommended. The owner answered: "1. Yes to both".

Still open, and able to wait until federation is built: which of Matrix or
XMPP comes first. No federation is built in milestone one.
