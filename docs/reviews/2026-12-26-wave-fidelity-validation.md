# Wave fidelity validation

Independent check of the claim "Ratatoskr is moving towards the Wave protocol and platform", against the repository at `bf730d2` and the surviving Wave sources. Written 27 December 2026 (UTC). Nothing in `/home/claude/ratatoskr` was changed.

Marks used: **[V]** read today in the code, plan or a primary source; **[I]** my inference; **[R]** recollection, not re-checked.

## 1. Verdict

| Sense of "Wave" | Verdict | One-line reason |
|---|---|---|
| **Product** (what a user sees) | **Partly, and on course** | The 53-feature checklist tracks the hosted product closely and M1 targets its core. Only three goals are built, M2 to M4 have no goals at all, and two M1 details are already weaker than Wave (thread structure, per-blip read state). |
| **Platform** (data model, extension APIs) | **Partly, with one contradiction** | Blips, inline anchors, participants and an append-only log exist. The wavelet does not, and the store schema is built so that it cannot: access, log and snapshots are all keyed by wave. Robots, gadgets, the Data API and embedding exist only as rows in a CSV. |
| **Protocol** (client-server and federation wire) | **No, and it should stay no** | Nothing is wire-compatible with Wave and nothing is planned to be. The *shape* is close: the client protocol is Wave in a Box's three calls, and the proposed federation model is Wave's host/remote model without OT. |

Plainly: **Ratatoskr is building a Wave-inspired product on a different protocol.** For the protocol that does not matter, because there is no Wave network left to join and Wave's own engineers regard the OT-plus-XMPP design as the part that failed. For the platform it does matter, in one place: the project's own foundations document calls "the wavelet as the unit of sharing" Wave's first lasting contribution (`docs/foundations.md`, conclusion), and the code written so far does not have one.

The six proposed changes move the project **towards** Wave's design, some of them almost exactly. They do not close the wavelet gap, and two of them need amending (sections 5 and 6).

## 2. Wave elements against Ratatoskr

Classifications: **faithful**; **adapted** (concept preserved in another form); **planned**; **replaced** (deliberately); **missing** (no plan); **contradicted** (the current design works against it). "Checklist only" means the item appears in `docs/feature-checklist.csv` but in no goal of `docs/roadmap/plan.toml`. The plan has goals only for M0, M1 and MR **[V]**, so everything in checklist phases 2 to 4 is an intention, not a plan.

### Data model and ids

| Wave element (source) | Ratatoskr today | Class | Evidence |
|---|---|---|---|
| Wave = set of wavelets; each wavelet has its own participant list and set of documents; a user sees only the wavelets they are on (architecture whitepaper) **[V]** | A wave is one participant list plus one Loro document. No wavelet level. | **Contradicted** | `toskr-wave/src/lib.rs` module doc and `struct Wave`; `toskr-store` tables `wave_participant`, `wave_change`, `wave_snapshot` all keyed by `wave_id`. Checklist row 1 says "one Loro document per wavelet", so the code already departs from the project's own checklist. |
| Wavelet as the unit of concurrency, access control and hosting (architecture whitepaper) **[V]** | The wave is all three. | **Contradicted** | Same. `hub.rs::open` checks `is_participant(wave, address)`. |
| Documents as generic named containers in a wavelet: `conversation`, `b+…`, `tags`, `roles`, `attach+…`, `r+…` robot data, `listing` (`IdConstants.java`) **[V]** | One root container, `blips`. No notion of a named data document. | **Missing** | `const BLIPS` in `toskr-wave/src/lib.rs`. Gadget state "in a Loro map" is checklist only. |
| Wave id = domain + local id, e.g. `example.com/w+2cDs_sd`; wavelet id = hosting domain + local id; wavelet name = both (waveid spec, federation spec) **[V]** | Caller-chosen free string, no domain; tests use `w+1`. | **Missing today; planned** by proposed change 1 | `Store::create_wave(id, …)`; `wave.id TEXT PRIMARY KEY`. |
| Blip ids `b+…`, unique in the wavelet (conversation spec) **[V]** | `BlipId(TreeID)`, a Loro tree node id. | **Adapted** | `struct BlipId`. |
| Participants are wavelet metadata outside any document, changed by `add_participant` / `remove_participant` operations in the same versioned delta sequence (conversation spec; federation spec) **[V]** | Outside the document (matches Wave). Changed by direct table writes with no history (does not match). | **Adapted now; faithful if** proposed change 3 lands | `Store::add_participant`; `wave_participant.added_at` only. |
| Roles in a `roles` data document in the wavelet; `wavelet.modifyParticipantRole` (`IdConstants.java`, `OperationType.java`) **[V]**. The 2009 access-control whitepaper says per-wavelet levels were "yet to be determined" **[V]** | Read-only role is goal G1.4, held in the store. | **Planned, adapted** | `plan.toml` G1.4. |

### Conversation model

| Wave element | Ratatoskr today | Class | Evidence |
|---|---|---|---|
| Manifest document: `conversation` > `blip` > `thread` > `blip`; threads are entities with ids; root thread implicit (conversation spec) **[V]** | A Loro tree of blips. A reply is a child node. There is no thread entity. | **Adapted, lossy** | `Document::add_blip`, `reply`, `tree()`. See 3.3. |
| Inline reply: `thread inline="true"` in the manifest plus a `<reply id>` element at the anchor point in the parent blip's document **[V]** | Child blip with a Loro cursor stored in its metadata; follows edits. | **Adapted, concept preserved** | `Document::reply_inline`, `resolve_anchor`; test `inline_reply_is_anchored_inside_a_blip_and_follows_edits`. |
| Blip document: `contributor` elements, `body`, `line` elements, `style/` and `link/` annotations **[V]** | One `author` string written by the client; plain `LoroText`. Rich text is G1.5. | **Adapted; contributors missing** | `new_blip` writes `AUTHOR`; review finding 2. |
| Deleted blips marked `deleted` in the manifest **[V]** | No delete operation exposed. | **Missing** | No delete in `Document`'s public API. |
| Live cursors as `user/d|r|e/<session>` annotations in the document, so in history **[V]** | Planned as an ephemeral channel. | **Replaced** | Checklist "Author indicators" row; `foundations.md`. |
| Private reply = a separate conversation wavelet whose manifest carries `anchorWavelet`, `anchorBlip`, `anchorOffset`, `anchorVersion`; the anchor lives in the private wavelet so the parent does not reveal it **[V]** | Nothing. | **Contradicted by schema; checklist only** (phase 2, "separate wavelet with a shorter participant list") | No goal. Access is per wave. |
| User-data wavelet (`user+…`), sole participant the user, never federated; holds read state, thread state, per-user gadget state (architecture whitepaper; `model/supplement/` file names) **[V]** | Nothing built. G1.5 check `unread-state` is per wave ("unread until opened"). | **Planned in weakened form** | `plan.toml` G1.5; checklist says per-blip via "per-user data document". The goal and the checklist disagree. |
| Tags document **[V]** | None. | **Checklist only** ("Tags, mute and archive", phase 2, flagged unverified there) | |

### Concurrency, history, integrity

| Wave element | Ratatoskr today | Class | Evidence |
|---|---|---|---|
| Operational transformation; one server history per wavelet; client holds one unacknowledged delta (OT whitepaper) **[V]** | Loro CRDT. | **Replaced** | `decisions/editing-engine.md` (provisional). |
| Host server transforms, **validates**, applies, assigns version (architecture whitepaper) **[V]** | Hub thread applies in one order and assigns `seq`. No validation of content: any participant's bytes are merged. | **Adapted; validation lost** | `hub.rs::submit`, `Wave::apply_update`. |
| Complete append-only delta history per wavelet | Append-only log with database triggers, plus snapshots; replay equals live. | **Faithful in concept** | `wave_change` triggers; tests `change_log_replay`, `snapshot`. |
| Hashed version: version number plus rolling hash over applied deltas (federation spec) **[V]** | `seq` only; no hash. Log stores re-exported bytes, not received bytes. | **Missing** | `Store::append_change`; review finding 3. |
| Signed deltas: author's domain signs, `ProtocolSignedDelta`, signer info with certificate chain (federation spec) **[V]**. The spec itself says these techniques "have not yet been fully implemented" **[V]** | None. | **Missing; "decide now, build later"** in the review | |
| Delta author must be an explicit participant, authenticated by their provider (federation spec) **[V]** | Submitter checked as participant; authorship inside the bytes unchecked. | **Adapted, defective; fixed by** proposed change 2 | `require_participant`; review finding 2. |
| Playback over the delta sequence (hosted product) | Goal G1.6 with Loro checkout. | **Planned, adapted** | `plan.toml` G1.6; `LoroDoc::checkout`, `fork_at` exist in the vendored loro 1.21.3 **[V]**. |

### Protocols

| Wave element | Ratatoskr today | Class | Evidence |
|---|---|---|---|
| Client-server as open-sourced: `Authenticate`, streaming `Open` (snapshot then deltas), `Submit` with acknowledgement (`waveclient-rpc.proto`) **[V]** | `authenticate`, `open` (snapshot frame, then update frames), update frames answered by `submitted`. | **Adapted, same shape** | `protocol.rs`; G1.3 outcome says "authenticate, open and submit". |
| `Open` addressed by wave id plus wavelet id prefixes; resume with `known_wavelet` hashed versions; updates carry `wavelet_name`, `channel_id` **[V]** | Addressed by wave only; always a full snapshot. | **Missing; partly planned** by proposed change 4 | `ClientMessage::Open { wave }`; backlog note on reconnect. |
| Protocol version in the open request (whitepaper: version 1) **[V]** | None. | **Planned** by proposed change 4 | |
| Whitepaper's own status: not Google's production protocol; errors, auth, search, recovery all "TBD" **[V]** | n/a | There is no finished Wave client protocol to be faithful to. | |
| Federation over XMPP: host (upstream) and remote (downstream) wavelets; `wavelet-update` pushed as PubSub message; `submit-request`, `history-request`, signer get/post as IQ; retry queue per remote domain **[V]** | Nothing built. M4 title only. | **Replaced in transport; adapted in topology** (proposal) | `plan.toml` M4; review section 2. |
| User-data wavelets and all-local private replies are never federated **[V]** | n/a | Depends on the wavelet. | |

### Extension platform

| Wave element | Ratatoskr today | Class | Evidence |
|---|---|---|---|
| Robots as participants: 16 event types (`WAVELET_BLIP_CREATED` … `OPERATION_ERROR`), about 48 current operations (`wavelet.appendBlip`, `document.modify`, `robot.fetchWave` …) (`EventType.java`, `OperationType.java`) **[V]** | README goal; checklist phase 2 via MCP plus webhooks. No goal. One helpful seam: `Hub::submit` takes the address separately from the connection. | **Checklist only, adapted** | `feature-checklist.csv` Extensions rows. |
| Context levels `ROOT, PARENT, SIBLINGS, CHILDREN, SELF, ALL` (`Context.java`) **[V]**; event filtering; proxying-for; Active API | Checklist phase 2, "new design". | **Checklist only** | |
| Gadgets with shared state in the wave and per-user private state (`GADGET_STATE_CHANGED`; `DocumentBasedGadgetState`) **[V]**; OpenSocial container **[R]** | Checklist phase 3: sandboxed iframe or wasmtime, state in a Loro map. | **Checklist only, adapted** (OpenSocial dropped) | |
| Data API reusing the robot operation set (`dataapi/` in the server tree **[V]**; reuse is per the project's research) | Checklist phase 2, same idea. | **Checklist only** | |
| Embed API | Checklist phase 3. | **Checklist only** | |
| Import/export (`robot.exportDeltas`, `robot.importSnapshot` …) **[V]** | Nothing. | **Missing** | |

## 3. The deliberate departures

### 3.1 CRDT instead of OT: sound, with two losses to repair

What Wave's design gave, and whether a Loro core with a per-wave home server keeps it:

- **Convergence and a single history.** Kept. The hub applies every change in one place and logs it in one order (`hub.rs`), which is the role Wave's host had. The order is no longer needed for correctness, only for history.
- **Server-side validation.** Lost. Wave's server validated operations before applying them **[V]**. `Wave::apply_update` merges whatever bytes a participant sends: a client can write any container, overwrite another blip's `author`, or fill the document with junk, and it becomes permanent history. This is repairable without OT: import into a `fork()` first, check the result against the wave's schema, and only then apply (the API exists **[V]**; the cost is unmeasured **[I]**).
- **Access control.** Kept in principle, since the server is the gatekeeper, but at the wrong granularity (3.2).
- **Verifiable history.** Lost, and only half restored by the proposals. Wave named every state by version plus a rolling hash, so a remote server or client could detect a host that rewrote or forked history. Signed origin envelopes restore *who wrote this*; nothing restores *this is the history everyone else was shown*. A hash chain over the change log (each entry commits to the previous entry's hash) is a few lines and one column, and gives the same property. Worth adding while the schema is at version 2.
- **Playback.** Kept, arguably improved: checkout to any version is built into Loro. One caution: a CRDT history is a graph, and playback needs a line. The home server's log order is that line, exactly as Wave's version number was. That argues against treating the log position as purely server-internal (see 5).

**What Wave's engineers said.** Joseph Gentle, who worked on Wave, wrote in 2020 that OT's need for a central server made federation complicated and buggy, that federating on top of OT was the wrong approach, and that CRDTs "would let us remake Wave, but simpler and better" ([josephg.com](https://josephg.com/blog/crdts-are-the-future)) **[V]**. So the largest departure is one a Wave engineer recommends. I found no Wave engineer arguing that OT itself was essential.

### 3.2 One Loro document per wave: this loses the wavelet, and it is the departure that matters

Wave's concurrency unit was the wavelet: one version sequence covering all of a wavelet's documents. A Loro document has one version vector covering all its containers. So **one Loro document per wavelet, with named root containers as Wave's documents, is a near-exact mapping** **[I]**. One Loro document per *wave* is where fidelity is lost, and with it:

- **Private replies.** They need a second participant list inside one wave. The schema has one. The review's remedy (reserve a document id in the wire frame, build later) leaves the store untouched, and the store is the expensive part: G1.4 is about to build access control keyed on `wave_id`, G1.6 playback, G1.7 search-respects-access and G1.8 notifications will all follow it.
- **Per-user data.** Wave's read state, collapsed threads and private gadget state lived in a wavelet only the user could see. Ratatoskr has nowhere to put them, and G1.5's unread check has quietly dropped to wave level.
- **Federation scope.** In Wave the host of a wavelet is the provider of whoever created it, so a private reply started by a remote user is hosted by *their* server, and wavelets with only local participants are never sent anywhere **[V]**. "One home server per wave" cannot express either.

Cost of fixing now: a `wavelet` table between `wave` and the three dependent tables, a wavelet id in frames and hub commands, and ids of the form Wave used (`conv+root`, `user+<address>`). No released data exists. Cost later: a migration of every stored wave and a rewrite of access checks in four or five goals.

### 3.3 The blip tree: close, but threads are gone

Wave distinguishes continuing a thread from starting a new one (`blip.continueThread` versus `blip.createChild` **[V]**). A blip can carry several reply threads, each a sequence. Ratatoskr's tree has only "child of". Two replies under one blip are either siblings (then two separate threads cannot be told from one thread of two) or nested (then a flat exchange becomes ever deeper). Inline threads have the same problem: a second message in an inline thread must either nest or carry its own copy of the anchor, which can drift apart from the first. Adding thread nodes to the tree (blip > thread > blip, with the anchor on the thread) restores Wave's structure. It is cheap now and awkward once a client renders the tree.

### 3.4 Participants outside the document: faithful, once they are in the log

This is less of a departure than the brief assumes. Wave's own conversation spec says participants are wavelet metadata "outside document form" **[V]**. What Wave had and Ratatoskr lacks is that adding and removing a participant were *operations in the wavelet's history*. Proposed change 3 supplies exactly that. Keeping roles in server-held log entries, not in the mergeable document as Wave's `roles` data document did, is the better choice for a CRDT, where concurrent edits to an access list would merge instead of being ordered.

### 3.5 Custom client protocol: nothing is lost

The open-sourced Wave client protocol declares itself a partial draft that is not what Google ran **[V]**. Ratatoskr's protocol has the same three verbs. Fidelity here is satisfied by matching the semantics that mattered: addressing by wavelet, resume from a known version, one acknowledgement per submission.

### 3.6 Email from the first milestone, and AI agents through MCP

Email integration is not a Wave feature; it is what Gentle said Wave should have done from day one ([Hacker News](https://news.ycombinator.com/item?id=3101201)) **[V]**. Agents through MCP preserve the robot concept if, and only if, an agent is a participant with an address, its changes are attributed to it in history, and it is driven from the committed change stream. None of that is designed yet. One real difficulty **[I]**: Wave's events were semantic (`BLIP_SUBMITTED`, `WAVELET_PARTICIPANTS_CHANGED`), and the server could produce them because it understood every operation. Ratatoskr's server handles opaque bytes, so it must derive events by diffing (Loro's `subscribe_root` exists **[V]**), and `BLIP_SUBMITTED` has no natural trigger without Wave's notion of finishing an edit.

### 3.7 Things dropped that Wave's people called mistakes, and things they called essential

- Called mistakes, by an engineer, and dropped: federation built on OT; a very large Java codebase; no email bridge (Gentle, both links above) **[V]**. Dropping these is sound.
- Dropped on the project's own reasoning, not on an engineer's statement that I could find: cursors in permanent history; OpenSocial for gadgets; the GWT client. Reasonable, but the attribution in `docs/foundations.md` ("one wart worth dropping") is the project's judgement.
- Called essential by an engineer: I found no such statement about any dropped element. That the wavelet is structurally essential is my reading of the architecture whitepaper, not a quotation.

## 4. Is Wave-protocol compatibility a meaningful target?

No.

- **Apache Wave**: retired 15 January 2018; GitHub repository archived 8 February 2019, 406 commits **[V]**.
- **Federation spec**: a 2009 draft that states its own signing was not fully implemented **[V]**. The project's research says Wave in a Box shipped with federation and verification off; I did not re-check that file.
- **SwellRT**: README still advertises Matrix federation; no dates were readable. Wikipedia describes it in the past tense with a last release in 2017 **[V, weak]**.
- **Kune**: GitHub repository describes itself as a mirror; kune.cc returned only an application shell **[V]**. Not confirmed working.
- **Rizzoma**: the site is up with sign-in and describes OT-based editing **[V]**. Nothing suggests it speaks the Wave federation protocol; the repository page could not be read (rate limit at the fetch service).
- **Walkaround**: Google Code archive only (project research; not re-checked).
- **wiab.pro**: a fork with its own client-server protocol **[V, search snippet]**.
- **SupaWave** (`vega113/supawave`): not in the project's research. A fork of Apache Wave with 2,272 commits against upstream's 406, building on Java 17 and Jetty 12, with a site at supawave.ai offering registration and a "Robot & Data API" **[V, stored copies from November 2026]**. Whether it federates, and how active it is this month, I could not establish. It is the one sign of life in the Wave codebase. It is a server, not a network.

There is therefore no network to interoperate with, and the client protocol was never a standard. Fidelity to Wave should mean four things instead, and the project should be judged on them:

1. **Model**: wave, wavelet, named documents; participants as versioned operations; conversation as convention over generic documents. *Partly met; the wavelet is absent.*
2. **Guarantees**: one authority per wavelet; authenticated authorship; complete, replayable, tamper-evident history. *Authority and replay met; authorship and tamper-evidence not yet.*
3. **Platform**: robots as ordinary participants with events, operations, context and proxying; gadget state as shared document data; a data API with the same operation surface. *Intended, undesigned.*
4. **Migration** (optional): the ability to import a Wave export. *Absent; low priority, though SupaWave makes it less hypothetical than it was.*

## 5. The six proposed changes and the federation model

| Proposal | Wave counterpart | Direction | Comment |
|---|---|---|---|
| 1. Domain-scoped, server-generated wave ids `<domain>/<random>` | Wave id = domain + local id, `example.com/w+2cDs_sd` **[V]** | **Towards; nearly identical** | Adopt Wave's form outright: `<domain>/w+<random>`, and define wavelet ids at the same time (`conv+root`, `user+<address>`). |
| 2. Loro peer ids bound to accounts; reject blobs naming peers the submitter does not own | Delta `author` must be a participant, vouched for by their provider **[V]** | **Towards** | Also restores Wave's blip `contributor` list, derivable from operations. Peer ids per (wave, address, session) will make version vectors grow with every session **[I]**; measure before fixing the granularity. |
| 3. Membership and role changes in the change log, positioned against document versions | `add_participant` / `remove_participant` as wavelet operations in the delta sequence **[V]** | **Towards; this is Wave's design** | Key it by wavelet, not wave. |
| 4. Versioned envelope, request ids, open-with-version, document id in frames, size limit | Protocol version in open; `known_wavelet` resume; `wavelet_name` addressing **[V]** | **Towards** | See the amendment on `seq` below. |
| 5. Handle updates with missing dependencies | Wave's federation proxy requests missing history from the host on a version gap **[V]** | **Towards if "request the missing range"**; "reject" is the non-Wave option | Prefer request-then-apply for servers; reject is acceptable for browsers. |
| 6. Tighten addresses to the Matrix localpart and JID intersection; mark accounts local | Wave addresses are email-format strings **[V]** | **Away, and risky as written** | See below. |
| Federation: one home server per wave; other servers accept only what it relays | One host per **wavelet**; remote providers hold cached copies and submit to the host **[V]** | **Towards in topology; coarser in unit** | Make it one home server per wavelet. |
| Signed update envelopes from origin servers; received bytes kept verbatim | `ProtocolSignedDelta` inside the applied delta; signer info and certificate chain **[V]** | **Towards** | Missing counterpart: the history hash. |
| Standard protocol (Matrix or XMPP) as control plane, native data plane | Wave carried everything, data included, over XMPP PubSub **[V]** | **Away in transport, deliberately** | Reasonable: the data-over-XMPP part is what Gentle describes as buggy. |

**Three things I would alter.**

1. **Do not demote the log position.** The review says to drop `seq` from anything clients depend on because entry boundaries differ between servers. That conflicts with its own proposal to keep received bytes verbatim under an origin signature: a signature covers one blob, so catch-up between servers must replay the home server's stored envelopes, not a fresh `export(updates(vv))`, which would produce different bytes that no signature covers **[I]**. Remote servers would therefore mirror the home server's log, entry for entry, which is what Wave's remote wavelets did with the host's delta sequence. The home server's log position is then meaningful everywhere, and it is the natural playback axis. Use version vectors for a browser's resume; keep the home log position (with a hash chain) as the history coordinate.
2. **Scope the address tightening to local account names.** G1.9 makes arbitrary email addresses participants. Valid email local parts include characters that Matrix localparts or JIDs forbid, so applying the intersection to participant addresses would turn away real correspondents. Restrict what a *local account* may be called; accept any deliverable email address as a participant.
3. **Add the wavelet before G1.4, as a seventh change.** Reserving a document id on the wire is not enough; see 3.2.

## 6. What would have to change, and whether it should

| To turn "partly" or "no" into "yes" | Should it change? |
|---|---|
| Introduce the wavelet: a table under `wave`; participants, change log and snapshots keyed by wavelet; one Loro document per wavelet; wavelet id in frames and hub commands | **Yes, before G1.4.** Highest-value change in this report. |
| Per-user data wavelet (or its plain-table equivalent) for per-blip read state; bring G1.5's `unread-state` check into line with the checklist | **Yes.** A plan change, so it needs the owner's approval. |
| Thread nodes in the blip tree | **Yes, before G1.5** renders the tree. |
| Named data documents in a wavelet (tags, gadget state, robot data) as a stated convention over Loro root containers | **Yes, as a convention now;** build with M2. |
| Schema validation of submitted updates (import into a fork, check, then apply) | **Yes,** in or just after G1.4. Wave had it and nothing else stops a participant corrupting a wave. |
| Hash-chained change log | **Yes;** cheap now, restores Wave's tamper-evidence. |
| Detail M2 as goals for robots: events derived from the change stream, operation set, context levels, proxying-for, agent as participant | **Yes, at the M1 gate** as the plan already requires. Until then "platform" rests on a spreadsheet. |
| Port Wave's OT | **No.** The departure is the better choice and a Wave engineer says so. |
| Speak Wave's client-server protocol on the wire | **No.** It was never finished. |
| Speak the Wave Federation Protocol over XMPP | **No.** No peers exist. If XMPP is chosen as control plane, do not revive the 2009 stanzas. |
| Keep cursors in history; OpenSocial gadgets | **No.** |
| Roles as a mergeable `roles` document | **No.** Server-ordered log entries are safer under a CRDT. |
| Import of Wave exports | **Not now.** Revisit if SupaWave proves to have users. |

## 7. What I could not verify

- **Google's archived API documentation** (Robots protocol, Gadgets guide, Embed and Data API pages): web.archive.org is blocked from this environment. Robot events, operations and context levels are verified from the Apache source instead; gadget state mechanics, OpenSocial hosting and the Embed API are from recollection and the project's research.
- **Data model whitepaper**: both surviving copies refused the fetch. The architecture whitepaper, conversation spec, id spec and federation spec cover the same ground and were read.
- **Access control whitepaper**: read from the Git mirror only; the Subversion copy refused the fetch.
- **Federation spec**: the summary I obtained omitted the exact history-hash steps and the operation-class list. The existence and role of the hashed version are verified; the algorithm is not.
- **`reference.conf`** (federation and verification off by default) and **whether Wave in a Box had playback**: not re-checked; the second remains open in the project's own backlog.
- **Descendant activity dates**: GitHub commit pages for SwellRT and SupaWave refused the fetch; the Rizzoma repository hit a rate limit at the fetch service. Status is from landing pages and stored copies, some weeks old.
- **SupaWave**: the repository README (stored 11 November 2026) says legacy robot and Data API surfaces are unsupported in the default build, while its site advertises a Robot and Data API. I could not resolve the difference.
- **Statements by Wave engineers other than Gentle** (Lassen, North, Wang, Prasanna): none retrieved.
- **Cost of fork-and-validate in Loro**, and **version-vector growth from per-session peer ids**: inferred, not measured.
- No code was built or run; classifications rest on reading.

## 8. Sources

**Repository** (at `bf730d2`): `CLAUDE.md`, `README.md`, `docs/foundations.md`, `docs/research/wave_architecture_and_codebase.md`, `docs/research/wave_feature_inventory.md`, `docs/feature-checklist.csv`, `docs/roadmap/plan.toml`, `docs/roadmap/decisions/editing-engine.md`, `crates/toskr-store/src/lib.rs`, `crates/toskr-wave/src/lib.rs`, `crates/toskr-server/src/{protocol,hub}.rs`; vendored `loro` 1.21.3 (`src/lib.rs`); `/home/claude/reports/Protocol and federation review.md`.

**Wave specifications and whitepapers (read)**
- Conversation model spec: https://svn.apache.org/repos/asf/incubator/wave/trunk/spec/conversation/convspec.html?p=1400000
- Federation protocol draft: https://svn.apache.org/repos/asf/incubator/wave/trunk/spec/federation/wavespec.html?p=1400000
- Identifiers spec: https://svn.apache.org/repos/asf/incubator/wave/whitepapers/waveid/waveidspec.html
- Architecture whitepaper: https://svn.apache.org/repos/asf/incubator/wave/tags/wave-0.4-rc1/whitepapers/google-wave-architecture/google-wave-architecture.html
- OT whitepaper: https://svn.apache.org/repos/asf/incubator/wave/trunk/whitepapers/operational-transform/operational-transform.html?p=1400000
- Client-server protocol whitepaper: https://apache.googlesource.com/incubator-retired-wave/+/refs/tags/wave-0.4-rc1/whitepapers/client-server-protocol/client-server-protocol.rst
- Access control whitepaper: https://apache.googlesource.com/incubator-retired-wave/+/refs/tags/wave-0.4-rc1/whitepapers/access-control/access-control.rst

**Apache Wave source (read)**
- Repository: https://github.com/apache/incubator-retired-wave
- `waveclient-rpc.proto`: https://apache.googlesource.com/incubator-retired-wave/+/refs/heads/master/wave/src/proto/proto/org/waveprotocol/box/common/comms/waveclient-rpc.proto
- `IdConstants.java`: https://apache.googlesource.com/incubator-retired-wave/+/refs/heads/master/wave/src/main/java/org/waveprotocol/wave/model/id/IdConstants.java
- `EventType.java`: https://apache.googlesource.com/incubator-retired-wave/+/refs/heads/master/wave/src/main/java/com/google/wave/api/event/EventType.java
- `OperationType.java`: https://apache.googlesource.com/incubator-retired-wave/+/refs/heads/master/wave/src/main/java/com/google/wave/api/OperationType.java
- `Context.java`: https://apache.googlesource.com/incubator-retired-wave/+/refs/heads/master/wave/src/main/java/com/google/wave/api/Context.java
- Robots server tree: https://apache.googlesource.com/incubator-retired-wave/+/refs/heads/master/wave/src/main/java/org/waveprotocol/box/server/robots/
- Supplement model: https://apache.googlesource.com/incubator-retired-wave/+/refs/heads/master/wave/src/main/java/org/waveprotocol/wave/model/supplement/

**First-hand accounts (read)**
- Joseph Gentle, "CRDTs are the future": https://josephg.com/blog/crdts-are-the-future
- Joseph Gentle on Hacker News: https://news.ycombinator.com/item?id=3101201

**Current status (read)**
- SwellRT: https://github.com/SwellRT/swellrt ; https://en.wikipedia.org/wiki/SwellRT
- Kune: https://github.com/comunes/kune ; https://kune.cc
- Rizzoma: https://rizzoma.com
- SupaWave: https://github.com/vega113/supawave ; https://supawave.ai
- wiab.pro: https://github.com/jorkey/wiab.pro
- Wikipedia, Google Wave: https://en.wikipedia.org/wiki/Google_Wave

**Not readable**
- https://svn.apache.org/repos/asf/incubator/wave/tags/wave-0.4-rc1/whitepapers/data-model/data-model.html and its Git mirror
- https://svn.apache.org/repos/asf/incubator/wave/tags/wave-0.4-rc1/whitepapers/access-control/access-control.html
- web.archive.org copies of code.google.com/apis/wave
- https://github.com/rizzoma/rizzoma ; commit listings for SwellRT and SupaWave
