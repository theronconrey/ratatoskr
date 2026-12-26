# Protocol and federation review

Independent review of Ratatoskr at `bf730d2`, 26 December 2026. Nothing in the repository was modified.
Claims are marked **[V]** verified (read in the code, a spec or a registry today), **[I]** inferred, or **[M]** from memory and not re-checked.

## Verdict

1. **The client-server wire protocol is the low-stakes choice. The data model is the high-stakes one.** G1.5 embeds the web client in the binary, so client and server always ship together and the wire can change freely until third-party clients or robots exist. What cannot change cheaply is what gets persisted: wave ids, the change log, who authored what, and how membership changes are recorded. Several of those are wrong for federation today.
2. **Keep the custom WebSocket protocol, but reshape it now** (version negotiation, request correlation, version-vector resume, no server sequence numbers as a client cursor). Do not adopt Loro's server crate. Borrow the design of Loro's protocol; adopting its wire format is optional.
3. **Do not make clients speak Matrix or XMPP.** Neither carries binary, both impose limits that hurt live editing, and it would tie the browser to a transport that is not yet chosen.
4. **Do not tunnel the live CRDT stream through Matrix or XMPP as the only path.** Use the standard protocol as the *control plane* (identity, discovery, server authentication, invitations, membership, notifications, optionally low-rate durable checkpoints) and carry live update bytes over a native server-to-server channel that reuses the client protocol's semantics. This is also the only shape in which "support both" is realistic, and the only one that keeps the single-binary operating model.
5. **Decide now that each wave has one home server that is authoritative for access**, and say so in writing. The code already assumes it; federation over a CRDT is only safe if every server makes the same accept/reject decision.
6. If one standard must be named first: **Matrix as control plane** (permissive Rust libraries, live ecosystem). XMPP is the better pipe for a transient live stream but has no Rust server-to-server library. I hold this with moderate confidence; see open questions.

## 1. Client-server protocol options

| Option | For, under the federation assumption | Against | Judgement |
|---|---|---|---|
| **a. Keep custom protocol** (`crates/toskr-server/src/protocol.rs`) | Smallest surface. Already carries Loro bytes unchanged, so the same payload can go to any transport. Maps directly onto the hub. Free to change while the client is embedded. | Has defects today (section 3): no version, no correlation ids, errors name no wave, full snapshot on every open, exposes the server-local `seq`. No fragmentation, keepalive or eviction message. | **Keep, with the changes in section 4.** |
| **b. Loro sync protocol** | Spec v1 is small and sensible: rooms keyed by 4-byte CRDT magic plus room id (max 128 bytes); `JoinRequest` carries app-defined auth bytes and the client's version; `JoinResponseOk` returns `read`/`write`; `DocUpdate` batches with an 8-byte batch id; `Ack` with status codes (permission_denied, invalid_update, payload_too_large, rate_limited); fragmentation above 256 KiB with a 10 s reassembly timeout; text `ping`/`pong`; `RoomError` evicted/rejoin; `Leave`; ephemeral (`%EPH`) and persisted-ephemeral (`%EPS`) rooms for presence. **[V]** The npm client would give G1.5 reconnect, fragmentation and acks for free. `evicted` is exactly what G1.4's removed-participant check needs. | Immature. Rust `loro-websocket-server` is 0.1.0, one release (2025-11-30), 740 downloads total; it depends on `loro-protocol ^0.1.0` while the protocol crate is at 0.3.0, and the spec had a breaking v0→v1 change, so the Rust server probably speaks the old wire **[I]**. Its source persists snapshots only, authorises only at join, has no per-update hook, discards the result of `doc.import` and still broadcasts, and ignores the joiner's version for Loro rooms **[V, from docs.rs source]**. It is built on tokio-tungstenite 0.27, not axum. So the hub's log, sequence numbers and access checks do not map onto it at all. npm `loro-websocket` 0.6.2 was last published 2026-01-04, about a year ago **[V]**. No control plane (wave list, participants, unread, playback, search). E2EE (`%ELO`) is described in the README (AES-GCM, keys left to the app) but is not in `protocol.md`, and the Rust server only indexes headers **[V]**. Nothing in it helps federation: it is a client-to-relay protocol with no identity, signing or server-to-server notion. | **Do not use the server crate.** Using only the `loro-protocol` codec crate (MIT) behind the existing hub is viable but buys little; treat as an optional one-day spike, not a commitment. Copy its ideas regardless. |
| **c. Clients speak Matrix or XMPP** | One protocol family. Existing chat clients could see a wave as a room. Identity, sync and push are already specified. | Matrix: JSON only, so updates are base64; a whole event is capped at 64 KiB **[V via Synapse `MAX_PDU_SIZE = 65536` and the spec's size-limit text; the v1.20 page was too long to re-read]**; every update becomes a permanent, signed DAG event; homeservers rate-limit client sends. The one prior art, matrix-crdt, throttles writes to one flush per 500 ms, needs snapshots to avoid replaying room history, has no presence support, is MPL-2.0 and was last published in March 2023 **[V]**. XMPP: XML stanzas, base64 again, in-band binary (XEP-0231) is meant for a few KB **[V]**. Either way Ratatoskr must then *be* a homeserver or XMPP server to its own browser, or require one beside it. Locks the client to a federation choice not yet made. | **Reject.** |
| **d. HTTP/JSON for control, WebSocket for live data** | Wave list, participants, unread, search and playback are request/response and will be needed in G1.5–G1.7 anyway; robots and the agent interface (M2) want plain HTTP. Leaves the socket as a pure replication channel whose semantics a federated server can reuse unchanged. | Two surfaces to authenticate (solved by the session tokens already in the backlog). | **Recommended complement to (a).** |

How (b)'s concepts would map if borrowed: room id = wave id; join payload = session token; joiner's version = Loro version vector, answered by `Wave` exporting `ExportMode::updates(&vv)`; `Ack` batch id replaces `Submitted { seq }`; `permission` = participant role from the store; `RoomError evicted` = participant removed. The change-log `seq` stays server-internal.

## 2. Federation transport options

| Option | How updates would travel | For | Against |
|---|---|---|---|
| **Matrix, as an application service beside a homeserver** | Custom timeline events (e.g. `org.ratatoskr.wave.update`) with base64 Loro bytes, batched; room membership = participants. | Least code: `ruma-appservice-api` 0.18.0 (MIT) **[V]**. Homeserver does signing, state resolution, discovery. Tuwunel and Continuwuity are Apache-2.0 and listed Stable on matrix.org **[V]**; as separate processes their licence does not bind Ratatoskr anyway. `rate_limited: false` in the registration lifts limits for the service's users **[V]**. | A second daemon and database: breaks the Hula "one binary" model. Appservices receive only presence, typing and receipts as ephemeral data **[V, spec v1.20]**, so every update is a persisted PDU on every participating homeserver, forever. 64 KiB cap forces chunking of snapshots and large pastes. Conduit-family churn and incompatible databases are documented in `docs/research/rust_ecosystem_for_rebuild.md`. |
| **Matrix, federation API in the binary** | Same events, sent as PDUs in `/send` transactions (Synapse expects up to 50 PDUs and 100 EDUs per transaction **[V, Synapse constants]**). | Single binary. `ruma-federation-api` 0.17.0 and `ruma-state-res` 0.19.0 exist, MIT **[V]**. | This is writing a homeserver subset: room versions, auth rules, state resolution, key server, backfill. Largest option by far. |
| **XMPP, as a component (XEP-0114) beside a server** | PubSub (XEP-0060, Stable) items or custom `<message>`/`<iq>` payloads with base64; what Wave in a Box did. | Stanzas are transient and streamed, so a good fit for a live feed with no imposed history. PubSub/MUC are hosted by one server, which matches the home-server model exactly. `tokio-xmpp` 6.0.0 has `Component`; `xmpp-parsers` 0.23.0 has pubsub types **[V]**. MPL-2.0 is file-level copyleft and the workspace already accepts it (`Cargo.toml` notes `imbl` under Loro). | Second daemon again (Prosody is MIT, ejabberd GPL **[M]**; separate processes). No XMPP shared-editing standard to join: XEP-0284, 0058 and 0228 are all Deferred **[V]**. Stanza size limits are per-server configuration **[M]**. xmpp-rs releases roughly yearly (6.0.0 in June 2026). |
| **XMPP, server-to-server in the binary** | As above. | Single binary; smaller than Matrix federation. | No Rust library: tokio-xmpp exposes client and component connections only **[V, docs.rs index]**; RFC 6120 s2s, dialback/SASL EXTERNAL and stream management would be written from scratch. |
| **Native data plane + standard control plane (recommended)** | Live Loro updates over Ratatoskr's own authenticated server-to-server channel, using the client protocol's join/update/ack semantics with the remote server acting for its users. Matrix or XMPP carries identity, discovery, invitations, membership and notifications; optionally a checkpoint event every N minutes for durability and for plain chat clients. | No payload cap or rate limit on the hot path. No permanent per-keystroke history on third-party servers. Works in one binary for Ratatoskr-to-Ratatoskr. Either standard, or both, can be bound later behind a narrow interface. Mirrors how Matrix itself handles real-time media: Matrix for membership and signalling, media out of band. | It is still a private protocol for the part that matters, so the standard buys reach to people, not to documents. Two things to secure instead of one. |

**Why Wave's XMPP federation was hard, and what carries over.** Per `docs/research/wave_architecture_and_codebase.md`: one host per wavelet ordered and transformed every operation; integrity rested on a rolling hash over exact protobuf bytes plus per-domain certificate signatures; it needed an external XMPP server; the spec had internal inconsistencies and never left draft. A CRDT removes the ordering and the rolling hash. It does **not** remove the need for a single access authority, per-origin signatures, or history catch-up. SwellRT's 2016 move to Matrix was a GSoC project ("Wave Federation protocol over the Matrix Protocol") **[V, title only]**; I could not retrieve how it carried deltas, and SwellRT is defunct, so it is weak evidence.

**What Matrix's event graph implies.** Matrix would hold a second history beside Loro's. Its state resolution can retroactively reject an event (for example an update racing a ban). Loro cannot un-import an operation, so a server that already merged it diverges unless it rebuilds the document from accepted events **[I]**. This is the strongest technical reason to keep access decisions with one home server rather than with distributed state resolution, and to treat Matrix membership as a mirror of the home server's decision.

**Supporting both.** Realistic only if the internal interface is narrow: resolve an address to a server; deliver or receive a signed update envelope; request catch-up from a version vector; announce a membership change; invite. Abstracting Matrix room state and XMPP affiliations behind one model is not realistic. Bind one first.

## 3. Findings in the current code

**Hurts federation; fix before more is built on it**

1. **Wave ids are caller-chosen free strings with no domain.** `Store::create_wave(id, …)` takes any `&str`; `wave.id TEXT PRIMARY KEY`; tests use `"w+1"` (`toskr-store/src/lib.rs`, `toskr-server/src/tests.rs`). The store has no notion of the server's own domain at all. `docs/foundations.md` line 114 says "design ids for federation later"; later is expensive because the id is the key of `wave_participant`, `wave_change`, `wave_snapshot`, and will be in URLs and in G1.8 email links.
2. **Authorship is asserted by the client and never checked.** `Document::new_blip` writes `author` as an ordinary map entry; `Wave::apply_update` imports opaque bytes after checking only that the submitter is a participant (`toskr-wave/src/lib.rs`). Any participant can create a blip "by" someone else or overwrite the field later. `wave_change.author` records the submitter of a blob, which may contain other peers' operations. Loro peer ids are random and bound to nobody (`Document::new` never calls `set_peer_id`). I consider this a mistake independent of federation; G1.5's author indicators and G1.6's playback will build on it.
3. **The log stores re-exported bytes, not what was received.** `Wave::apply_update` logs `Document::import`'s re-export ("what was actually applied, not the bytes received"). A signature over the original update can never be verified from the log, and a log cannot be relayed with its origin's signature.
4. **Membership has no history.** `wave_participant` holds current rows and `added_at`. G1.4 (next goal) adds removal and read-only. For playback and for federation, a remote server must know whether an author was a participant *at the causal point* of an operation. Membership changes need to be entries in the wave's log, positioned against document versions.
5. **Updates with missing dependencies are mishandled** **[I, from code plus Loro's `ImportStatus::pending` docs; not tested]**. `Document::import` ignores the import status. Such an update leaves the version vector unchanged, so the client is told `submitted` with no `seq` ("nothing new") while Loro buffers it in memory, unlogged. If the dependency arrives later from someone else, the buffered operations are logged under that person's name; if the hub drops the wave first, they are lost. Out-of-order delivery is normal between servers.
6. **`seq` is on the wire** (`Opened.seq`, `Submitted.seq`). It is a per-server counter (`Store::append_change`), and log entry boundaries will differ between servers. Nothing a client stores, links to or plays back should be addressed by it. Use Loro version vectors or frontiers.
7. **Protocol defects that will bite G1.5 regardless**: no protocol version anywhere; `ServerMessage::Error` carries no wave and no request id, so a client that pipelines two updates cannot tell which failed; unknown frame kinds are `BadRequest` with no room to extend; no size limit below tungstenite's 64 MiB default **[V]**; every `open` returns a full snapshot (already in the backlog).
8. **Address rules are too loose.** `normalize_address` accepts anything shaped `x@y`. Matrix localparts and XMPP JIDs each restrict characters; `account` does not distinguish local from remote. `wave.creator REFERENCES account(address)` means a wave homed elsewhere cannot be stored.
9. **Loro does not record change timestamps** (`set_record_timestamp` is never called), so the only "when" is `wave_change.recorded_at`, which differs per server. Playback across servers would disagree.

**Helps federation; keep**

- `local@domain` participant addresses map directly to Matrix user ids and bare JIDs.
- Participants and access live outside the CRDT, on the server (`toskr-wave` module docs). Correct: a CRDT merges whatever it is given, so access must be enforced by a gatekeeper. It matches both XMPP's hosted-node model and Matrix room membership.
- `Document` is storeless and separate from `Wave`. A remote server's cached copy or a federation agent can hold a `Document` without the store.
- The hub's `Command` enum is a clean seam. `Hub::submit` already takes `address` separately from `conn`, so one connection (a remote server) acting for several users is a small step. A federation agent is another task sending commands, which is the Hula agent model.
- Updates are opaque bytes end to end, so any transport can carry them.
- Blip ids (`BlipId(TreeID)`) are unique within a wave and become global once the wave id is.

**Structural limits to be aware of**

- The hub is one authority per process, access is checked only at `open` (subscription equals permission), and subscriber channels are unbounded: a stalled remote server would grow memory without limit.
- One wave is one `LoroDoc`. Loro has no partial replication, and `export_snapshot` ships full history including deleted text. Wave's private replies were separate wavelets; here they would need separate documents, so frames should be addressable by wave *and* document.
- The federation wire would carry Loro's encoding, and Loro is still a provisional choice (R.2). Envelopes must name the engine and encoding version.
- A remote server must trust the home server for access decisions and for not withholding updates. It need not trust it for authorship if origin servers sign their users' updates, which is the one idea of Wave's federation worth keeping.

## 4. Recommendation

### Change now (before G1.4 and G1.5)

1. **Domain-scoped, server-generated wave ids.** Add the server's own domain to configuration; generate ids as `<domain>/<random>`; keep the whole id under about 120 bytes so it fits Loro's 128-byte room id and Matrix's 255-byte limits. Remove caller-chosen ids from the public path.
2. **Bind Loro peer ids to accounts.** The server issues or registers a peer id per (wave, address, session), stores the mapping, and rejects an update whose blob metadata names a peer the submitter does not own (`LoroDoc::decode_import_blob_meta` exposes the version-vector range **[V]**). Derive authorship from the operation's peer, not from a document field.
3. **Put membership and role changes in the change log** as typed entries with the document version they took effect at. Do this as part of G1.4, not after.
4. **Fix the protocol envelope**: a `hello` with a protocol version; a client-chosen id on every request, echoed in `submitted` and `error`; `open` takes an optional version vector and returns a delta; drop `seq` from what clients depend on; reserve frame kinds and add a document id beside the wave id; set an explicit maximum message size.
5. **Handle `ImportStatus::pending`**: reject or request the missing range; never report it as "nothing new". Write the test first to confirm finding 5.
6. **Tighten addresses** to the intersection of Matrix localpart and JID rules, and mark accounts as local.

These are schema and wire changes; the store is at version 2 and nothing is released, so they are cheap today.

### Decide now, build later

- **One home server per wave is the access authority**; other servers accept only what the home server relays. Record it as an owner decision.
- **Signed update envelopes**: origin domain, author address, peer ids, engine and encoding version, raw bytes, signature. Add the log columns and keep received bytes verbatim now; implement signing with federation.
- **Playback positions are Loro frontiers**, and change timestamps are recorded in Loro, before G1.6 is designed.
- **Native data plane plus one standard control plane**, behind the narrow interface in section 2. Name Matrix or XMPP first only after the spike below.
- **Control operations over HTTP/JSON, live data over WebSocket** (option d).

### Can wait

- Which of Matrix or XMPP, and component/appservice versus in-binary.
- Fragmentation, keepalive, presence rooms, bounded subscriber queues.
- Adopting the `loro-protocol` wire format.
- End-to-end encryption.
- Multi-document waves (only the addressing is reserved now).

## 5. Open questions and what I could not verify

- **Loro protocol repository activity.** GitHub API access was refused in this session and the repository page I got was a stored copy from 2026-10-08 (40 stars, 90 commits). Registry dates are verified; recent commit activity is not. Evidence that settles option (b): a one-day spike running npm `loro-websocket` 0.6.2 against the hub through the `loro-protocol` 0.3.0 codec.
- **Matrix event size limit** in the v1.20 text itself: the page was truncated before that section. The 65,536-byte figure comes from Synapse's source and earlier spec text.
- **Custom ephemeral events in Matrix rooms** (MSC2477): status not found. If merged and deployed, live updates could travel unpersisted and the case against tunnelling through Matrix weakens. Matrix v1.20 (2026-12-17) added sticky and delayed events **[V]**; I did not assess whether sticky events suit presence.
- **Federation-side rate limits** on real homeservers for a room emitting several events per second: not measured. A test room between two Tuwunel instances would settle it.
- **SwellRT's Matrix design**: details not retrievable.
- **XMPP stanza size defaults** in Prosody and ejabberd, and their licences: from memory.
- **Finding 5** is inferred, not reproduced.
- **Matrix versus XMPP first** rests on a judgement that ecosystem and libraries outweigh XMPP's better fit as a stream. If the owner's real goal is reaching existing XMPP users, that reverses.

## 6. Sources

Code: `crates/toskr-server/src/{protocol,hub,lib,tests}.rs`, `crates/toskr-wave/src/lib.rs`, `crates/toskr-store/src/lib.rs`, `Cargo.toml`, `Cargo.lock`, `docs/roadmap/plan.toml`, `docs/foundations.md`, `docs/research/*.md`, `docs/roadmap/decisions/*.md`; vendored `loro` 1.21.3, `loro-internal` 1.21.3, `tungstenite` 0.29.0 sources.

- Loro protocol spec: https://raw.githubusercontent.com/loro-dev/protocol/main/protocol.md
- Loro protocol README: https://raw.githubusercontent.com/loro-dev/protocol/main/README.md and https://github.com/loro-dev/protocol (stored copy, 2026-10-08)
- `loro-websocket-server` 0.1.0 source: https://docs.rs/crate/loro-websocket-server/0.1.0/source/src/lib.rs
- crates.io API (versions, dates, licences) for `loro-protocol`, `loro-websocket-server`, `loro-websocket-client`, `loro`, `ruma`, `ruma-state-res`, `ruma-federation-api`, `ruma-appservice-api`, `matrix-sdk`, `tokio-xmpp`, `xmpp-parsers`, `xmpp`, `jid`: https://crates.io/api/v1/crates/<name>
- npm registry for `loro-websocket`, `loro-adaptors`, `loro-protocol`, `matrix-crdt`: https://registry.npmjs.org/<name>
- Matrix Application Service API v1.20: https://spec.matrix.org/latest/application-service-api/
- Matrix Client-Server API v1.20 (first part only): https://spec.matrix.org/latest/client-server-api/
- Matrix v1.20 release: https://matrix.org/blog/2026/12/17/matrix-v1.20-release/
- Synapse constants (`MAX_PDU_SIZE`, transaction sizes): https://sources.debian.org/data/main/m/matrix-synapse/1.146.0-3/synapse/api/constants.py
- Matrix limits summary: https://www.github.com/jryans/matrix-limits
- Matrix server list and licences: https://www.matrix.org/ecosystem/servers/
- matrix-crdt: https://www.npmjs.com/package/matrix-crdt and https://awesome.ecosyste.ms/projects/github.com%2FyousefED%2Fmatrix-crdt
- SwellRT GSoC 2016 project: https://summerofcode.withgoogle.com/archive/2016/projects/5749069813121024
- tokio-xmpp: https://docs.rs/tokio-xmpp ; xmpp-parsers XEP coverage: https://xmpp.org/software/xmpp-parsers
- XEP list and statuses: https://xmpp.org/extensions ; XEP-0284: https://xmpp.org/extensions/xep-284.html ; XEP-0231: https://xmpp.org/extensions/xep-231.html
