# Design reference for four gaps

Compiled 26–27 December 2026. Reference and design material only: this report describes how existing systems solve four problems and what their builders have documented about the costs. It does not recommend, rank or choose.

## Scope and method

The four topics are per-blip read state, threads as entities, validation of submitted updates, and tamper-evident history. For Wave I read the source directly from a clone of `apache/incubator-retired-wave` (master `e4cb87f`, last commit 27 January 2018), and the specifications and whitepapers from the `wave-0.4-rc1` tag of the same repository, which still carries `spec/` and `whitepapers/`. SupaWave was read from a clone of `vega113/supawave` (`7b3897d`, 24 December 2026). Loro was read from the crate source that Ratatoskr builds against (`loro` 1.21.3) and from `loro-dev/loro-docs` (`d28df9b`, 26 December 2026). Matrix, Zulip, Discourse, Keyhive, p2panda, C2SP, Rekor, Hypercore, Yjs, Automerge and ProseMirror material came from clones of their repositories at the commits listed in the source list; RFCs and a few articles came through a page-summarising fetch tool, which returns a summary and sometimes only the first part of a long page. Crate versions and licences came from the crates.io API on 27 December 2026 (UTC). Anything stated from memory and not checked in this session is marked **[recollection]**. Paths under "Wave" are relative to `wave/src/main/java/org/waveprotocol/` unless they start with `spec/` or `whitepapers/`.

Schemas, field names and algorithms are given in code blocks. Prose from sources is paraphrased.

---

## 1. Per-blip read and unread state

### 1.1 How Wave did it

**Where the data lived.** Per-user state for a wave lived in a *user-data wavelet* (UDW) inside that wave, with the user as its only participant. The architecture whitepaper says the UDW appears only in that user's view of the wave, is always hosted by the user's own provider wherever the rest of the wave is hosted, and is not federated (`whitepapers/google-wave-architecture/google-wave-architecture.rst`, lines 93–118). The wavelet id is built from the prefix `user` and the participant's address (`wave/model/id/IdConstants.java`: `USER_DATA_WAVELET_PREFIX = "user"`; `IdUtil.java` lines 129–165).

**Layers of the "supplement".** The code separates storage from meaning:

| Layer | Class | Role |
|---|---|---|
| Storage | `wave/model/supplement/WaveletBasedSupplement.java` (implements `PrimitiveSupplement`) | Reads and writes documents in the UDW; no semantics |
| Semantics | `SupplementImpl.java` (implements `Supplement`) | Defines what "unread", "archived", "followed" mean over the primitives |
| Wave-aware | `SupplementedWaveImpl.java` (implements `SupplementedWave`) | Joins the supplement with the live conversation model (current versions of blips and wavelets) |
| Client | `wave/client/wave/LocalSupplementedWaveImpl.java` | Optimistic wrapper that hides the lag between a local edit and its server-assigned version |
| Schema | `wave/model/schema/supplement/UserDataSchemas.java` | Document schemas for each UDW document |

**Documents in the UDW** (`WaveletBasedSupplement.java`, constants):

```
m/read          read state per conversational wavelet
m/presentation  thread collapse state
m/folder        folder membership
m/archiving     archive versions per wavelet
m/muted         follow/mute flag
m/cleared       cleared flag
m/abuse         spam/"wanted" evaluations
m/seen          last-seen hashed version, last-notified version
m/gadgets       private per-user gadget state
```

**Read-state layout.** One `<wavelet>` element per conversational wavelet, holding versions as attributes (example from the class comment, reformatted):

```xml
<data>
  <wavelet i="example.org!conv+root">
    <all v="25"/>
    <participants v="12"/>
    <blip i="8fJd77*2" v="7"/>
    <all v="28"/>
    <blip i="8fJd77*7" v="38"/>
    <blip i="8fJd77*7" v="11"/>
  </wavelet>
</data>
```

Tags: `wavelet` (attribute `i` = wavelet id), `blip` (`i` = blip id, `v` = version), `participants` (`v`), `tags` (`v`), `all` (`v`, the wavelet-wide override). The schema (`UDW_READ`) restricts `v` to non-negative integers.

Duplicate entries are legal. Values are read through `DocumentBasedMonotonicMap` and `DocumentBasedMonotonicValue` (`wave/model/adt/docbased/`): the effective value for a key is the largest, a write that is not larger than the current value is skipped, and redundant entries can be cleaned up on observation. In the example the wavelet read version is 28 and blip `8fJd77*7` is read at 38. This is what lets two devices of the same user write read versions concurrently through OT without a conflict: both inserts survive and the maximum wins.

**How "unread" was computed** (`SupplementImpl.java`):

```java
private boolean isUnread(int read, int modified) {
  return read == PrimitiveSupplement.NO_VERSION || read < modified;
}

public boolean isBlipUnread(WaveletId waveletId, String blipId, int version) {
  return isUnread(primitive.getLastReadBlipVersion(waveletId, blipId), version)
      && isUnread(primitive.getLastReadWaveletVersion(waveletId), version);
}
```

`version` is the blip's last-modified version, which is the wavelet version at which the blip was last changed (`wave/model/wave/Blip.java`, `getLastModifiedVersion`; `SupplementedWaveImpl.isUnread`). So a blip is unread when neither the per-blip read version nor the wavelet-wide `all` version has reached the blip's last-modified version. The participant list and the tags document are tracked the same way against the wavelet's current version.

| Action | What is written |
|---|---|
| Mark one blip read | `blip` entry set to `max(blip last-modified version, wavelet version)`, only if currently unread (`SupplementedWaveImpl.markAsRead(ConversationBlip)`; the comment notes the action is not idempotent because the wavelet version moves independently) |
| Mark wave read | `all` entry set to the current version of every wavelet |
| Mark wave unread | `clearReadState()`: the read state is removed |
| Archive | `m/archiving` gets `<archive i=wavelet v=version>` for every conversational wavelet; the wave is archived only while no wavelet's version exceeds the stored one, so new activity returns it to the inbox |
| Mute / follow | boolean in `m/muted`; `mute()` is implemented as `unfollow()`; inbox = followed and not archived |
| Folders | `<folder i="N"/>` elements; ids 1 (inbox), 3 (all) and 8 (trash) have special handling in `SupplementedWaveImpl.moveToFolder` |
| Seen | `m/seen` stores, per wavelet, the *hashed version* (version plus history hash) last seen: `<seen i=… signature=…>` |
| Notified | `<notified i=… v=…>`; a notification is pending when seen version < notified version; an older boolean `pending` flag is kept for migration |
| Thread collapse | `m/presentation`: `<conversation i=…><thread i=… state=…/></conversation>`; `ThreadState` is `COLLAPSED` or `EXPANDED`, both meaning an explicit user choice |

"Seen" and "read" are separate: seeing records that the wave was opened at a given hashed version and clears pending notification; reading is per blip.

**Client behaviour.** The reading feature marks a blip read when the focus frame moves onto it (`wave/client/wavepanel/impl/reader/Reader.java`, `startReading`/`stopReading`). `LocalSupplementedWaveImpl` documents a timing problem: read state is version-based, and a local edit only gets its version when the server acknowledges it, so marking a blip read at the moment of a local edit leaves it looking unread a moment later. The wrapper treats the blip being read as read regardless, re-marks recently read blips every 10 seconds (`REPEAT_MS`), stops on a remote edit to that blip, and evicts after 60 seconds (`EVICT_TIME_MS`) because it cannot tell when all local operations have been acknowledged.

**Server use.** The search digest counts unread blips server-side by walking every blip and calling `supplement.isUnread(blip)` (`box/server/waveserver/WaveDigester.java`, lines 177–188), so the inbox count needs the UDW and the conversation loaded.

**Synchronisation across devices.** The UDW is an ordinary wavelet: every client of the same user opens it as part of the wave view, and changes travel as deltas through the same OT channel as content. No separate protocol exists for read state.

**SupaWave.** Same design. Differences found in `wave/model/supplement/`: gadget state and `m/gadgets` are removed; `isPinned`, `addFolder`, `removeFolder` are added (a pinned folder); a new `PublicWaveReadStateBootstrap.seedIfPublicWave` sets the wavelet read version to the current version when a UDW is first created for a viewer of a public wave, so existing content in a public wave starts as read while private waves start unread. Its plans folder holds work items on wrong unread counts for shared waves that have not yet been opened (`docs/superpowers/plans/2026-03-18-unopened-shared-wave-unread-plan.md`, `2026-03-28-public-wave-unread-badges-fix-plan.md`), which treat the problem as one of which UDW and read versions the server digest selects.

### 1.2 How other systems do it

| System | Unit of read state | What is stored | Sync between a user's devices | Threads |
|---|---|---|---|---|
| Wave | Blip, plus wavelet-wide override, participants, tags | Version numbers per user per wave, in a per-user wavelet | Ordinary wavelet deltas | Collapse state per thread; no per-thread read marker |
| Matrix (spec v1.20) | "Up to" marker per room, per thread | `m.receipt` EDU keyed by event id, receipt type, user; `m.fully_read` and `m.marked_unread` in room account data | `/sync`: receipts under `ephemeral`, markers under account data | Receipt carries `thread_id`: thread root event id or `main` |
| IMAP + CONDSTORE/QRESYNC (RFC 7162) | Message | `\Seen` flag; per-message mod-sequence | Client sends last known mod-sequence, server returns changed flags | Not addressed by these extensions |
| JMAP Mail (RFC 8621) | Email | `keywords` map with `$seen` | State strings and `/changes` calls | `Thread` object; mailbox has `unreadThreads` |
| Slack | Channel cursor; thread cursor on parent message | `last_read` timestamp | `conversations.mark` broadcasts to the user's open connections | Parent message carries `last_read`, `unread_count`, `subscribed` |
| Discord | Channel | One "Read State" per user per channel with counters | Internal service | Not documented in the source read |
| Zulip | Message | Row per (user, message) with a flags bitfield | `update_message_flags` events | Topics are an attribute of messages; unread ids are grouped by stream and topic |
| Discourse | Topic position, plus per-post timings | `topic_users.last_read_post_number`; `post_timings` rows | Server-side | Topics are flat; replies are post references |

**Matrix.** Receipts are "up to and including" markers so that a client does not send one per event (`content/client-server-api/modules/receipts.md`). Shape of the EDU content:

```json
{ "$event_id": { "m.read": { "@user:example.org": { "ts": 1661384801651, "thread_id": "main" } } } }
```

Receipt types are `m.read` (public) and `m.read.private` (never sent to other users; used to clear notification counts). Since v1.4 a receipt is unthreaded (no `thread_id`), in the main timeline (`thread_id: "main"`), or in a thread (`thread_id` = thread root event id); each (user, receipt type, thread category) has exactly one event id, and a client replaces an older receipt only when user, type and `thread_id` all match. An event is "in a thread" if it has `rel_type: m.thread` or reaches the thread root through relations within a recommended three hops; the thread root itself belongs to the main timeline. The *fully read marker* is a separate per-room pointer stored as `m.fully_read` in room account data, settable only through `POST /rooms/{roomId}/read_markers`; the spec describes three zones (read, partly read, unseen) delimited by the marker and the read receipt (`read_markers.md`). `m.marked_unread` (added in v1.12) is a manual per-room flag independent of both. Endpoint: `POST /_matrix/client/v3/rooms/{roomId}/receipt/{receiptType}/{eventId}`.

**IMAP.** RFC 7162 gives each message a 63-bit mod-sequence that the server raises when its metadata changes; clock-derived values are disallowed. `SELECT` returns `HIGHESTMODSEQ`; a client fetches flag changes with `UID FETCH 1:* (FLAGS) (CHANGEDSINCE 12345)`; a conditional write is `STORE … (UNCHANGEDSINCE n)` and conflicts come back as `[MODIFIED 7,9]`. QRESYNC adds `SELECT INBOX (QRESYNC (<uidvalidity> <modseq> [<known-uids>]))` and `VANISHED` responses for expunged UIDs. The RFC's own example treats `\Seen` as a private flag reaching only sessions of the same user.

**JMAP.** `keywords` is a map of lowercase keyword to `true`; `$seen` means read. Mailbox counters `unreadEmails` and `unreadThreads` are derived by the server; the RFC distinguishes a simple thread count from a "quality implementation" that considers every email in the thread.

**Slack.** `conversations.mark(channel, ts)` moves the read cursor for the token's owner and is broadcast to that user's other connections. A thread parent message carries `last_read`, `unread_count` and `subscribed` alongside `reply_count`, `latest_reply`, `reply_users` (docs.slack.dev, "Retrieving messages"). How thread subscriptions are stored is not publicly documented.

**Discord.** Discord's engineering post on rewriting its Read States service describes one Read State per user per channel (billions in total), each holding several counters that are updated atomically and often reset, such as the mention count; the service is touched on every connect, every message sent and every message read; each server keeps an LRU cache of millions of users backed by Cassandra, with writes committed on eviction and about 30 seconds after an update.

**Zulip.** `UserMessage` rows `(message_id, user_id, flags)` with a 32-bit flags field; flag names in `zerver/models/messages.py` begin `read`, `starred`, `collapsed`, `mentioned`. Initial client state carries `unread_msgs` with message ids grouped under `pms`, `streams` (by `stream_id` and `topic`), `huddles`, plus `mentions` and `count`; the server caps this at `MAX_UNREAD_MESSAGES = 50000` and reports truncation with `old_unreads_missing` (`zerver/lib/message.py`). Three event types keep it current: `message`, `update_message_flags`, `update_message` (`docs/subsystems/unread_messages.md`). Marking as read is driven by the "pointer" (selected message) passing over messages (`docs/subsystems/pointer.md`).

**Discourse.** `topic_users` has `last_read_post_number`, `last_visited_at`, `total_msecs_viewed`, `notification_level`; `post_timings` has one row per `(topic_id, post_number, user_id)` with `msecs`. A maintenance query recomputes `last_read_post_number` from the highest timed post (`app/models/topic_user.rb`).

**Google Docs and Notion.** No public documentation of per-user "seen" state for comments or changes was found. The Drive API comment resource has `resolved` and `deleted` but no per-reader state; Notion's API returns only unresolved comments.

### 1.3 CRDT-specific material

- **Version comparison needs a total or partial order per unit.** Wave's rule compares two integers because a wavelet has a single linear version. Loro identifies operations by `(peer, counter)` and versions by version vectors or frontiers; `LoroDoc::cmp_frontiers` returns an `Option<Ordering>` because two versions can be concurrent. A change carries `lamport`, `timestamp`, `deps` and `len` (`loro-internal/src/change_meta.rs`); `get_changed_containers_in(id, len)` and `find_id_spans_between(from, to)` report which containers a span of operations touched; `LoroText`/`LoroMap` expose last-editor queries (`get_last_editor`, `get_editor_at_unicode_pos`).
- **Ephemeral versus persisted state.** Loro's `EphemeralStore` is a timestamp-based last-write-wins key-value store whose entries expire (default 30 s); its documentation positions it for presence and cursors, explicitly outside the persisted document (`docs/tutorial/ephemeral.mdx`). Yjs's awareness protocol is the equivalent: a per-client clock plus JSON state, dropped after 30 s without renewal (`yjs/docs` `api/about-awareness.md`). Automerge documents "ephemeral data" for state that should not persist (`content/docs/reference/repositories/ephemeral.md`). None of the three positions these channels for durable read state.
- **Separate document per permission boundary.** The Yjs FAQ states that permissions cannot practically be enforced inside one document and that data needing different permissions belongs in separate documents (`api/faq.md`). Wave's UDW is the same idea applied to per-user data.
- **Published approaches.** A search for published designs for read state in CRDT or local-first applications (per-user documents, version-vector comparison) returned nothing specific; see 1.5.

### 1.4 Documented trade-offs

| Source | Trade-off or problem |
|---|---|
| Wave, `SupplementedWaveImpl.markAsRead` comment | Marking a blip read uses the current wavelet version, which moves independently of the blip, so the action is not idempotent; the code only writes when the blip is unread, to limit chatter |
| Wave, `LocalSupplementedWaveImpl` class comment | Version-based read state lags local edits; the fix is a periodic background re-mark with a time-based eviction because acknowledgement of all local operations cannot be observed |
| Wave, `WaveletBasedSupplement` comment | A TODO notes that the handling of mute and clear is wasteful (two separate boolean documents) |
| Wave, `WaveDigester` | Unread count for the inbox iterates every blip of the conversation with the user's supplement loaded |
| Matrix MSC3771, "Potential issues" | With many threads or long-lived rooms the number of receipts, the `/sync` response size and the processing effort grow without bound; a user with one threaded and one unthreaded client can see read state misrepresented when switching |
| Matrix MSC3771, "Alternatives" | Putting all threads' state in one receipt was rejected because concurrent clients updating it without reading first could corrupt it |
| Matrix MSC3440, "Limitations" | Receipts and markers assume one chronological timeline; before threaded receipts, clients had to synthesise thread read state and could lose notifications on a fresh start |
| RFC 7162 | Remembering expunged UIDs can grow without bound (the RFC gives a worst case near 64 GB per mailbox) and recommends a capped queue; a server keeping no expunge history is compliant but produces large `VANISHED` responses |
| Slack, `conversations.mark` | Callers are told to debounce (about 5 s suggested) |
| Discord engineering post | The Read States cache and write rate were large enough that garbage-collection pauses over the LRU cache caused latency spikes roughly every two minutes; shrinking the cache traded spikes for more database loads |
| Zulip, `docs/subsystems/sending-messages.md` | A row per recipient per message means N writes per message; measured latency was about 1 second per 2000 subscribers; "soft deactivation" skips rows for users inactive for weeks and backfills on return |
| Zulip, `unread_messages.md` | Accurate unread counts would otherwise need an unbounded message download, hence the capped `unread_msgs` structure |
| Discourse, `topic_user.rb` TODO | `last_read_post_number` and timings fall out of step when posts are marked skipped; the comment says the table is already large and should be split |

### 1.5 Not found or not verified

- No published design specifically for read state in a CRDT or local-first application was found. What exists is the general ephemeral/persisted split.
- Slack thread-subscription storage and Discord's client "ack" API are not officially documented for third parties; the Discord material is from its engineering blog only.
- Google Docs "new changes" indicators and Notion's per-user comment state: no public documentation found.
- RFC 7162 sections 6–10 and RFC 8621's `Email/changes` text were beyond what the fetch returned.
- Whether hosted Google Wave used the supplement code exactly as open-sourced is not verifiable.

---

## 2. Threads as an entity

### 2.1 How Wave did it

**The manifest.** Conversation structure lived in one document per conversational wavelet, with the fixed id `conversation`; blip content lived in separate documents with ids in the `b` namespace (`spec/conversation/convspec.rst`). The spec's terminology defines a thread as a sequence of blips each continuing the one before, and a reply as a thread attached to earlier material.

Manifest example from the specification:

```xml
<conversation sort="m">
    <blip id="b+a">                      <!-- first message -->
        <thread id="3Fsd">
            <blip id="b+aaa"></blip>     <!-- indented reply to "b+a" -->
            <blip id="b+aab"></blip>     <!-- continuation to "b+aaa" -->
        </thread>
        <thread id="jjKs">
            <blip id="b+aba"></blip>     <!-- another reply to "b+a" -->
        </thread>
    </blip>
    <blip id="b+b">                      <!-- continuation after "b+a" -->
        <peer id="chess+4342"></peer>
        <thread inline="true" id="J362">
            <blip id="b+baa"></blip>     <!-- inline reply to "b+b" -->
            <blip id="b+bab"></blip>
        </thread>
        <thread id="9dKx"> ... </thread> <!-- non-inline reply to "b+b" -->
    </blip>
</conversation>
```

Schema as enforced in code (`wave/model/schema/conversation/ConversationSchemas.java`, `MANIFEST_SCHEMA_CONSTRAINTS`):

```java
addChildren(null, "conversation");
addAttrs("conversation", "anchorWavelet", "anchorManifestOffset", "anchorVersion",
    "anchorBlip", "anchorOffset", "sort");
addChildren("conversation", "blip");
addAttrs("blip", "id");
addAttrWithValues("blip", "deleted", SchemaUtils.BOOLEAN_VALUES);
addChildren("blip", "thread");
addChildren("blip", "peer");
addAttrs("thread", "id");
addAttrWithValues("thread", "inline", SchemaUtils.BOOLEAN_VALUES);
addChildren("thread", "blip");
addAttrs("peer", "id");
```

Value checks: blip `id` must be a blip id; `anchorWavelet` a conversational wavelet id; the offsets and `anchorVersion` non-negative integers.

| Element | Meaning (spec) |
|---|---|
| `conversation` | Top element. Its direct `blip` children form the implicit *root thread*. Anchor attributes exist only for private replies (a separate wavelet anchored to a blip in the parent wavelet); `sort` orders sibling conversations lexicographically |
| `blip` | A message; `id` names the blip document. May contain `thread` and `peer` children. Optional `deleted` |
| `thread` | A sequence of messages replying to the parent blip. `id` is unique in the conversation and has no semantic meaning. Optional boolean `inline`, default false |
| `peer` | Reference to a non-conversational data document |

**One thread with two replies versus two threads with one reply each.** The difference is structural:

```xml
<!-- one thread, two blips: the second continues the first -->
<blip id="b+a">
  <thread id="r1"><blip id="b+b"/><blip id="b+c"/></thread>
</blip>

<!-- two threads, one blip each: two separate replies to b+a -->
<blip id="b+a">
  <thread id="r1"><blip id="b+b"/></thread>
  <thread id="r2"><blip id="b+c"/></thread>
</blip>
```

The model API mirrors it: `ConversationThread.appendBlip()` / `insertBlip(successor)` continue a thread; `ConversationBlip.addReplyThread()` starts a new one (`wave/model/conversation/ConversationThread.java`, `ConversationBlip.java`). The thread id is generated (`helper.createThreadId()`), and the root thread's id is the empty string (`WaveletBasedConversationThread.getId`).

**Ordering and nesting.** Order is document order: blips within a thread and threads within a blip are `DocumentBasedElementList`s over the manifest elements (`DocumentBasedManifestThread.java`, `DocumentBasedManifestBlip.java`). `getReplyThreads()` returns threads in manifest order, described in the code as the history of appends. Nesting is unbounded: blip → thread → blip → thread.

**Inline threads and their anchor.** An inline thread is anchored by an element in the *parent blip's content document*:

```xml
<line></line>that if ever<reply id='aF8j_s'></reply> anybody
```

`reply` with attribute `id` holding the thread id (`Blips.THREAD_INLINE_ANCHOR_TAGNAME = "reply"`, `THREAD_INLINE_ANCHOR_ID_ATTR = "id"`; blip schema: `addAttrs("reply", "id")`, allowed inside line containers and captions). Creating one is two steps in `WaveletBasedConversationBlip.addReplyThread(int location)`: insert the `<reply>` element at the location, then append `<thread id=… inline="true">` to the manifest. Because the anchor is an element inside the document, OT moves it with surrounding edits. `locateReplyThreads()` recomputes anchor offsets on each call by scanning the document, sorts threads by offset and puts threads with no anchor last (`Blips.INVALID_INLINE_LOCATION`); the returned locations are valid only for immediate use.

A code.google.com archive entry for wave-protocol issue 264 (seen as a search-result excerpt, not fetched in full) records that hosted Google Wave treated the four combinations of the `inline` attribute and the presence of an anchor differently, and that the Undercurrent/Wave in a Box client dropped the distinction: any reply thread is rendered at its anchor if it has one and at the end of the parent blip otherwise.

**Deletion.** The specification and the open-source model differ.

- *Specification* ("Deleting a blip"): delete the blips of all inline threads and remove those thread elements; turn the blip document into an empty document; then either set `deleted="true"` on the blip's manifest element if it still has non-inline replies, or remove the element. An empty thread is removed. Edits concurrent with the deletion are nullified in transform; replies created concurrently survive only if the blip element remains.
- *Apache Wave model code*: `WaveletBasedConversationBlip.delete()` deletes every reply thread (inline or not) and then the blip; `WaveletBasedConversationThread.deleteBlip` removes the manifest element and clears the blip content; `deleteSelfIfEmpty` removes a non-root thread once it has no blips; `deleteThread` also removes the `<reply>` anchor from the parent's content. The `deleted` attribute is in the schema but the two manifest classes do not read or write it (no occurrence in `DocumentBasedManifestBlip.java` or `DocumentBasedManifestThread.java`). The `ConversationBlip` interface comment still describes a logically deleted blip that survives as the parent of non-inline replies.

**SupaWave.** Manifest and schema are unchanged apart from defensive null handling in `DocumentBasedManifest.documentHasManifest`. Additions around the model: a `quasi` package with `QuasiDeletable` (entities shown in a "quasi-deleted" state), `ConversationBlipHierarchy`, and data documents for reactions, locks, tasks and direct messages. The blip schema gains an image `display-size` attribute.

### 2.2 How other systems do it

| System | Is a thread a stored entity? | How a message joins a thread | Nesting | Ordering |
|---|---|---|---|---|
| Wave | Yes: `<thread id>` element in the manifest | By position inside the thread element | Unlimited | Manifest document order; inline threads by anchor position |
| Matrix | No separate object; identified by the root event id | `m.relates_to` with `rel_type: m.thread` and the root's `event_id` | None: a root may not itself have a relation | Room DAG / server topological order |
| Slack | No; identified by the parent's `ts` | `thread_ts` equal to the parent's `ts` | None | Timestamp |
| Zulip | No; a topic is a string on each message | `(stream_id, topic)` | None | Message id |
| Email | No; reconstructed | `References`, `In-Reply-To`, sometimes subject | Unlimited | Sent date among siblings |
| JMAP | Yes: `Thread { id, emailIds }`, server-assigned | Server algorithm | Flat list | `receivedAt` |
| Discourse | Topic is the entity; replies are references | `reply_to_post_number` | Flat stream with reply links | `post_number` |
| Reddit-style | No; a tree of comments **[recollection]** | Parent id on each comment | Unlimited | Vote- or time-ranked among siblings |
| Google Docs comments | Yes: comment with a `replies` collection | Reply resource under a comment | One level | Time |
| Notion comments | Yes: `discussion_id` | Comment created with `discussion_id` | One level | Time |

**Matrix (MSC3440; spec `threading.md`).** Every thread event points at the root, never at the previous message:

```json
"m.relates_to": {
  "rel_type": "m.thread",
  "event_id": "$root",
  "m.in_reply_to": { "event_id": "$target" },
  "is_falling_back": true
}
```

`m.in_reply_to` with `is_falling_back: true` exists so that clients without thread support show a reply chain. The server bundles an aggregation on the root under `unsigned.m.relations.m.thread` with `latest_event`, `count` and `current_user_participated`; `GET /rooms/{roomId}/threads` lists roots and `GET /rooms/{roomId}/relations/{eventId}/m.thread` lists a thread's events.

**Slack.** A message is threaded if it has `thread_ts`; it is the parent when `thread_ts == ts`. Parent fields: `reply_count`, `reply_users`, `reply_users_count`, `latest_reply`, `subscribed`, `last_read`, `unread_count`; replies carry `parent_user_id`. `conversations.replies` returns the parent then the replies. A parent keeps its `thread_ts` after all replies are deleted.

**Email.** RFC 5256's `REFERENCES` algorithm (its historical note attributes it to the algorithm used in Netscape Mail and News 2.0–3.0 and cites Zawinski's "Message Threading"): (1) for each message, chain the ids in `References` parent-to-child, creating a dummy for any id with no message, never overwriting an existing parent link and never creating a loop, then make the last reference the message's parent; fall back to the first valid id in `In-Reply-To` when `References` is absent; (2) collect parentless messages under a root; (3) prune dummies, promoting their children; (4) sort; (5) merge top-level sets with the same base subject; (6) sort siblings by sent date. JMAP (RFC 8621) leaves the algorithm to the server but suggests joining two messages when they share a message id across `Message-Id`/`In-Reply-To`/`References` and have the same subject after stripping reply prefixes; because `threadId` is immutable, merging threads later means deleting and re-creating the emails under new ids.

**Document comments.** Drive API: a comment has `anchor` (a JSON string whose format the developer defines), `resolved`, `deleted`; replies are a sub-resource and a comment is resolved by posting a reply with `"action": "resolve"`. Notion: comments in the same thread share `discussion_id`; a reply is created by sending `discussion_id` instead of a `parent`.

### 2.3 Representations in CRDTs

**Loro movable tree** (`docs/tutorial/tree.mdx`, `blog/movable-tree.mdx`, `loro` 1.21.3 `LoroTree`).

- Based on Kleppmann et al., "A highly-available move operation for replicated trees". Every create or move is a move operation with a Lamport timestamp; all moves are applied in timestamp order, and one that would create a cycle is ignored but kept in the log, because whether it is safe can change when earlier operations arrive. Deletion is a move to a trash node; a deletion event covers the whole subtree and no events are emitted for the children.
- Each node has an associated `LoroMap` (`get_meta(TreeID)`), itself a child container of the tree, able to hold nested containers (text, lists).
- Sibling order uses fractional indexes (`enable_fractional_index(jitter)`; `create_at`, `mov_to`, `mov_after`, `mov_before`; `fractional_index(target)`). Equal indexes from different peers are ordered by peer id; jitter or index reset is used to make room between equal indexes.
- API surface relevant to conversation modelling: `children(parent)`, `roots()`, `parent(target)`, `is_node_deleted`, `get_nodes(with_deleted)`, `get_last_move_id`.
- The tree docs note that a child container created lazily by several peers at the same map key should use a mergeable container (`ensureMergeableList`) so that concurrent creation does not produce two competing containers.

**Loro movable list.** The movable-tree post notes that the alternative for ordered siblings is Kleppmann's list-move algorithm, which Loro uses for `LoroMovableList`; it gives each element a stable position at the cost of a more complex structure than fractional indexes.

**Anchors into text.**

| Library | Mechanism | Anchored to |
|---|---|---|
| Loro | `Cursor` from `get_cursor(pos, side)`; resolved with `LoroDoc::get_cursor_pos` | An operation id and container id, with `Side` (before, middle, after) (`docs/concepts/cursor_stable_positions.mdx`) |
| Yjs | Relative positions | An element of the shared type; the docs state all clients resolve it to the same index once synced, and recommend that comments be stored as document state or as relative positions (`api/relative-positions.md`, `yjs-prosemirror.md`) |
| Automerge | Cursors **[recollection]** | An operation id in a text object |
| Wave (OT) | An element in the document | Transformed with the text |

**Published examples.** No published example was found that models a Wave-style blip/thread/blip conversation on Loro, Yjs or Automerge. The closest material is general: the Loro tree tutorial (file-system and outline use cases) and Weidner's CRDT survey section on forests and trees (quoted in the Loro movable-tree post), which lists five ways to handle move cycles, including a server that rejects cycle-forming moves (Figma's approach).

### 2.4 Documented trade-offs

| Source | Trade-off or problem |
|---|---|
| Wave conversation spec, "Mechanisms" | The interactions of concurrent structural modifications "have yet to be detailed"; blip deletion leaves a deleted placeholder when non-inline replies exist; replies created concurrently with a deletion are lost if the blip element was removed |
| Wave model code | Anchor locations must be recomputed by scanning the blip document on every call; a TODO notes blip deletion should remove all inline anchors in one pass |
| wave-protocol issue 264 (excerpt) | The `inline` attribute and the presence of an anchor could disagree; the open-source client stopped distinguishing indented from inline replies |
| Matrix MSC3440 | Single-level only by design; alternatives weighed were threads-as-rooms (simpler clients and per-thread permissions, but membership and permissions must be kept in step with the parent room, and unaware clients fill with rooms), reply-chain threads (cannot be aggregated server-side), and MSC2836 server-side traversal (arbitrary width and depth complicate the interface; outside `/sync`) |
| Matrix spec | Thread membership through indirect relations is limited to a recommended three hops; servers must guard against loops |
| RFC 5256 | A false `References` header can graft one thread onto another; `In-Reply-To` is often malformed; truncated `References` break adjacency; subject merging can mis-collate and does not handle non-English reply prefixes |
| RFC 8621 | Thread ids are immutable, so a later merge forces email ids to change |
| Drive API docs | Anchors are immutable and their position is not guaranteed between revisions; anchored comments created through the API are shown as unanchored in the Google editors |
| Notion API docs | The API cannot start a discussion anchored to a text range and cannot read resolved comments; deleting the last comment removes the thread |
| Loro tree docs and blog | Fractional indexes have an interleaving problem, stated as acceptable for trees; no stable position is offered for tree children; index length grows by a byte roughly every 128 consecutive insertions at one end; ignored cycle-forming moves must still be stored; moving a node under a concurrently deleted ancestor needs care or users perceive data loss |
| Loro movable-tree post, on Evan Wallace's algorithm | Avoids undo-do-redo but must re-check connectivity to the root on each remote move, which is slow with many nodes |

### 2.5 Not found or not verified

- jwz.org could not be fetched (its robots file was unreachable); the algorithm is reported from RFC 5256, which does not use jwz's "container" and "id table" names.
- Reddit's data model and Automerge cursors are from recollection.
- How Google Docs and Notion store threads internally is not documented; only their public APIs are.
- The code.google.com issue 264 text was seen only as a search excerpt.
- No published Wave-like conversation model on a CRDT library was found.

---

## 3. Validating submitted updates

### 3.1 How Wave did it

**What the specifications require.** The federation specification and the architecture whitepaper both say the hosting server validates operations before applying them to a local wavelet (`spec/federation/wavespec.rst` line 253; architecture whitepaper line 157). The conversation specification says operations that violate a document's schema must be rejected by the server, and that the document's id namespace selects the schema (`convspec.rst`, "Document namespace and validation"). The access-control whitepaper adds that each provider on an address path validates and signs an operation (`whitepapers/access-control/access-control.rst`, lines 146–150).

**The validator.** `wave/model/document/operation/impl/DocOpValidator.java` runs an operation through `DocOpAutomaton` (`wave/model/document/operation/automaton/DocOpAutomaton.java`, about 1,550 lines) against an `AutomatonDocument` view of the current document and a `DocumentSchema`, without modifying the document. Results, most severe first:

```java
enum ValidationResult { ILL_FORMED, INVALID_DOCUMENT, INVALID_SCHEMA, VALID }
```

| Result | Meaning (from the enum comments) | Example violations in the automaton |
|---|---|---|
| `ILL_FORMED` | The operation is meaningless on any document | retain count not positive; insertion inside deletion; element end without start; attribute keys not strictly ordered; invalid UTF-16; adjacent annotation boundaries |
| `INVALID_DOCUMENT` | Well formed but does not match the document it is checked against | deleting characters or attributes that are not what the document holds |
| `INVALID_SCHEMA` | Applies cleanly but the result would break the schema | element type not permitted under its parent; attribute not permitted; deleting a required child; inserting before a required child |

`DocumentSchema` answers: may this element type appear under this parent (or at top level); is this attribute and value permitted; what characters are permitted (`NONE`, `BLIP_TEXT`, `ANY`); which children are required first. Concrete schemas are built with `AbstractXmlSchemaConstraints` (`addChildren`, `addAttrs`, `addAttrWithValues`, `addRequiredInitial`, overridable `permitsAttribute`): the manifest and blip schemas in `ConversationSchemas.java`, the UDW schemas in `UserDataSchemas.java`. `SchemaProvider.getSchemaForId(waveletId, documentId)` chooses by wavelet type and document id; anything else gets `NO_SCHEMA_CONSTRAINTS`.

Validation runs inside document application: `IndexedDocumentImpl.consume(op)` calls `maybeThrowOperationExceptionFor(op)` when the static `performValidation` flag is true (its default), validating once cheaply and again with a `ViolationCollector` to build the `OperationException`.

**What the Wave in a Box server checked on a submitted delta**, in order:

| Check | Where | On failure |
|---|---|---|
| Delta author equals the logged-in user | `box/server/frontend/ClientFrontendImpl.submitRequest` | `onFailure`, nothing applied |
| Delta is not empty | `WaveServerImpl.submitRequest`; `LocalWaveletContainerImpl.transformAndApplyLocalDelta` | failure |
| From a remote server: wavelet is local; delta parses; target version is not 0 (remote users may not create wavelets); signature verifies; signer known | `WaveServerImpl.submitRequest(WaveletName, ProtocolSignedDelta, …)` | `FederationErrors.badRequest` or `internalServerError` |
| Author is a participant (or the shared-domain participant is, or the wavelet does not exist yet) | `WaveServerImpl.submitDelta` → `WaveletDataUtil.checkAccessPermission` | bad request: not a participant |
| Target hashed version: equal to current → apply; same number but different hash → `InvalidHashException`; older → transform against the server history between the two versions; identical to an already applied delta (same author, same operations) → return the existing result, making submission idempotent | `WaveletContainerImpl.maybeTransformSubmittedDelta`, `transformSubmittedDelta`; `LocalWaveletContainerImpl` | bad request, or `OperationException` if transformation fails |
| Each operation applies: document operations pass well-formedness and document-match checks; `AddParticipant` fails on a duplicate; `RemoveParticipant` fails on a non-participant | `WaveletDataUtil.applyWaveletDelta`; `wave/model/operation/wave/AddParticipant.java`, `RemoveParticipant.java` | `OperationException` |
| Atomicity | `applyWaveletDelta` collects reverse operations and rolls back those already applied | whole delta rejected; a failed rollback is an `IllegalStateException` |

A rejected delta is not appended to the delta history and is not broadcast; the submitter receives an error string in `ProtocolSubmitResponse.error_message`. The client-server whitepaper states that a delta either fully succeeds or wholly fails.

**Schema enforcement was not switched on in the open-source server.** `box/server/util/WaveletDataUtil.java` builds server-side wavelets with `SchemaCollection.empty()` under the comment `TODO(ljvderijk): Schemas should be enforced, see issue 109`; the same empty collection is used in `SnapshotSerializer`, `CoreWaveletOperationSerializer`, `RobotWaveletData` and `OperationContextImpl`. The real schemas are instantiated only in the web client (`box/webclient/client/StageTwoProvider.java`: `new ConversationSchemas()`). So in Wave in a Box the server enforced well-formedness and document match, participant and version rules, but not the manifest or blip schema; the client enforced schemas on what it produced and applied. The same TODO and empty collection are present in the `wave-0.4-rc1` tag and in SupaWave.

**SupaWave.** No change to server-side validation was found. `DocumentBasedManifest.documentHasManifest` now catches runtime exceptions from a corrupt document and treats it as having no manifest, a tolerance for bad data rather than a prevention.

### 3.2 CRDT systems

**Loro 1.21.3** (crate source `src/lib.rs`, `loro-internal/src/encoding.rs`, `pre_commit.rs`; docs `concepts/import_status.mdx`, `concepts/when_not_crdt.mdx`).

| Facility | What it gives | What it does not give |
|---|---|---|
| `LoroDoc::decode_import_blob_meta(bytes, check_checksum)` → `ImportBlobMetadata { partial_start_vv, partial_end_vv, start_timestamp, start_frontiers, end_timestamp, change_num, mode }` | Which peers and counter ranges a blob covers, its dependencies' frontier, how many changes, and whether it is a snapshot, shallow snapshot or update — without importing | No view of the operations' content or target containers |
| Header checksum | Corrupt blobs are rejected before touching state; the persistence tutorial describes this as protection against bit flips | It is xxHash32 (MD5 in an outdated mode), not a cryptographic authenticator |
| `import` → `ImportStatus { success, pending }` | Counter ranges integrated and ranges buffered awaiting dependencies; `export_pending_updates` to persist the buffer | `pending: None` is not a statement that nothing is pending from earlier imports |
| `import_batch_detailed` → per-blob `ImportBlobOutcome` | Per-blob `Imported`, `Failed` (conflicting ids, undecodable bytes, bad checksum are found before anything is applied) or rolled back | — |
| `LoroError::UsedOpID` | Import refuses bytes that differ from operations the document already holds under the same ids, and changes nothing | Does not stop a fresh peer id from writing anything |
| `fork()` / `fork_at(frontiers)` | An independent copy on which an update can be trial-imported | Documented cost is O(n) time and space |
| `subscribe` / `subscribe_root` / `subscribe_jsonpath` → `DiffEvent` | Per-container diffs after an import, with the `origin` string passed to `import_with` | Events arrive after the merge |
| `diff(a, b)` → `DiffBatch`; `apply_diff`; `revert_to(frontiers)` | Compare two versions; produce compensating operations | Reverting adds new operations; history is not removed |
| `export_json_updates(start_vv, end_vv)`, `export_json_in_id_span` | Human-readable changes and operations for a version range | Requires the operations to be in a document already |
| `subscribe_pre_commit` → `PreCommitCallbackPayload { change_meta, origin, modifier }` | Runs before a local commit; the modifier can set message and timestamp; docs list validation and approval workflows among uses | The callback returns only keep/unsubscribe; no veto is exposed in this signature; it concerns local commits (including implicit ones triggered by import/export/checkout) |
| `get_change(id)`, `travel_change_ancestors`, `get_changed_containers_in`, `get_last_editor`, `get_creator_at` | Attribution by peer id | Peer ids are self-assigned 64-bit numbers |

Loro's own guidance (`when_not_crdt.mdx`) is that a CRDT merges and does not reject: remote edits cannot be rolled back on arrival, and hard invariants, uniqueness constraints and authorisation decisions that must hold at write time need an authority, a transaction, or a hybrid with server-side checks. The team's write-up of its own product (`blog/crdt-is-not-enough.mdx`) says its authentication is centralised and its end-to-end encryption uses a server-ordered linear log, and names Keyhive as the decentralised alternative it has not adopted. The `loro-protocol` server exposes an `authenticate(roomId, crdt, auth)` hook, which is per room, not per operation.

**Yjs.** The FAQ says permissions cannot practically be enforced within one `Y.Doc`. `y-protocols` `PROTOCOL.md` says Yjs has no built-in notion of a read-only peer and that a server may enforce one by rejecting incoming `SyncStep2`/update messages by their prefix bytes; it also notes awareness payloads are unauthenticated. Updates are opaque binary merges of structs identified by client id and clock **[recollection for the identifier structure]**; no pre-apply validation hook is documented in the sources read.

**Automerge.** Changes are content-addressed and list their dependencies by hash, and a change can be applied only when its dependencies are present (binary format spec). The newer sync layer, Subduction, gates at document-and-peer granularity with `syncPolicy(documentId, peerId)` returning `{ access, announce }`; `access: false` stops all movement of that document with that peer (`content/docs/reference/subduction/sync-policy.md`). Per-operation validation is not part of that interface.

### 3.3 Access control and validation in decentralised and local-first systems

**Matrix** (`content/server-server-api.md`). Checks on receipt of a PDU, in order:

```
1. valid event format for the room version      else dropped
2. passes signature checks                      else dropped
3. passes hash checks                           else redacted before further processing
4. passes auth rules against its auth events    else rejected
5. passes auth rules against state before it    else rejected
6. passes auth rules against current room state else "soft failed"
7. (v1.18) validated by the room's Policy Server, if enabled, else "soft failed"
```

A rejected event is not relayed and not referenced by later events. *Soft failure* exists because an event that references an old part of the graph (for example from a banned user) is indistinguishable from a legitimately delayed one: it is accepted into the graph and state resolution but not shown to clients or used as a parent. When branches merge, a state resolution algorithm decides the room state. Room version 12 changes state resolution again, gives creators an unbounded power level outside `m.room.power_levels`, and makes the room id a hash of the create event.

**Research and projects.**

| Work | What it says about validating operations | Revocation and concurrency |
|---|---|---|
| Kleppmann, "Making CRDTs Byzantine Fault Tolerant" (PaPoC 2022) | Updates name their causal predecessors by hash, forming a hash graph; a validity check must depend only on the update's causal history so every correct node decides alike; an update with a missing predecessor is never delivered; operation ids derive from the update hash because (node, counter) ids let a Byzantine node send different updates under one id and defeat version vectors; tolerates any number of Byzantine nodes | Access control is not covered; costs named are hash storage overhead and degradation under many concurrent heads; convergence for specific CRDTs is conjectured, performance unmeasured |
| Jacob and Hartenstein, "To the Best of Knowledge and Belief: On Eventually Consistent Access Control" (CODASPY 2025) | Formalises Matrix-style access control: an action is stored only if the final set of preceding actions authorises it, and executed only if the grow-only set of concurrent actions also does | Guarantees are "best of knowledge and belief", not linearizable |
| Dougal, "ERA: Epoch-Resolved Arbitration for Duelling Admins in Group Management CRDTs" (arXiv 2601.22963, for PaPoC 2026) | Revocation is non-monotonic, so previously valid events may be rolled back | Two admins revoking each other concurrently cannot be distinguished from a back-dated retaliation using the graph alone; seniority rules and event-id ordering are both exploitable; proposes optional epoch events from an external arbiter |
| Kuessner et al., "GUARDTs" (arXiv 2611.08083) | Path-based read/write capabilities delegated in signed, hash-linked events; a replica applies only writes whose authority it can verify | Writes: revocation wins; a write concurrent with or after a revocation of its capability is rejected, and optimistically applied writes are reverted when the revocation becomes known. Reads: only revocations that causally precede a delta remove access |
| Ink & Switch Keyhive (repo `design/convergent_capabilities.md`, `design/threat_model.md`; notebook) | Authority is reachability in a replicated, grow-only set of signed delegation and revocation certificates; the verifier holds the graph and the invoker presents only a signature; levels `Relay < Read < Edit < Admin` | Concurrent revocations both stand; mutual revocation is resolved by rotating the role, not by a tiebreak; each revocation records a watermark of content heads (`retain`) so the content layer can reject the revoked key's later edits; a genuinely old operation arriving late cannot be told from a back-dated one without a timestamping service; pre-alpha, unaudited |
| Beelay / Subduction (Keyhive notebook; Automerge docs) | The relay sees only ciphertext; peers sign messages; sync proceeds membership graph first, then documents | Subduction is described in the Keyhive README as Beelay's successor |
| p2panda-auth (`p2panda-auth/README.md`) | Group operations are signed and form a DAG; only operations by members with `Manage` are applied; access levels `Pull`, `Read`, `Write`, `Manage` with attachable conditions | Default "strong removal" resolver: removing or demoting a manager invalidates that member's concurrent actions and their dependants; mutual removals both apply; resolver is pluggable; APIs declared unstable |
| Weidner, "Architectures for Central Server Collaboration" (2024) | With a central server, the server validates each operation with application logic and may reject or modify it; clients then reconcile to the server's state (undo pending, apply remote, redo) | Calls literal CRDT or OT "likely overkill" for central-server applications and treats them as optimisations of server reconciliation |

**Schema validation elsewhere.**

- *ProseMirror.* The collab guide's central authority accepts steps only when the client's version equals its own (`if (version != this.steps.length) return`), applies each with `step.apply(this.doc)`, and otherwise the client rebases and resubmits (`markdown/guide/collab.md`). `Step.apply` returns a `StepResult` that either carries a new document or a failure (`prosemirror-transform/src/step.ts`); `Node.check()` raises if a node or its descendants do not conform to the schema (`prosemirror-model/src/node.ts`). The guide's sample authority does not itself call `check()` or test `failed`.
- *Firestore security rules.* A contrasting model: declarative conditions evaluated by the service per write, with `request.auth`, `resource.data` (current) and `request.resource.data` (proposed), for example `allow update: if request.resource.data.population > 0 && request.resource.data.name == resource.data.name;`. `get()`/`exists()` consult other documents, limited to 10 calls per single-document request and 20 for batches and transactions; `getAfter()` validates a batch as a whole.

### 3.4 Documented trade-offs

| Source | Trade-off or problem |
|---|---|
| Wave source (`WaveletDataUtil` TODO, issue 109) | Schema enforcement on the server was specified but left unimplemented in Wave in a Box |
| Wave `IndexedDocumentImpl.maybeThrowOperationExceptionFor` | Validation runs twice on failure because collecting diagnostics is more expensive |
| Wave `WaveletDataUtil.applyWaveletDelta` | Atomic deltas need reverse operations and a rollback path that can itself fail |
| Loro docs (`when_not_crdt.mdx`) | Merging is monotonic; remote edits cannot be rolled back on arrival |
| Loro crate docs | `fork` is O(n) in time and space; `import` implicitly commits the pending local transaction; pre-commit hooks also fire for those implicit commits |
| Loro team (`crdt-is-not-enough.mdx`) | Loading documents server-side to compare versions proved too costly on their first backend; their production design keeps the cloud handling bytes only, with centralised authentication |
| Yjs FAQ; y-protocols | Different permissions require different documents; read-only is enforced by dropping message types |
| Matrix spec | Soft failure is needed because delayed and evasive events look alike; soft-failed state events still take part in state resolution and may later need to be shown |
| Dougal (ERA) | Matrix state resolution can roll back repeatedly under adversarial event ids; no graph-only rule separates concurrent from back-dated revocation |
| Keyhive design docs | No forward secrecy; membership visible to relays; ordering is causal only; an ex-admin keeps revocation power over what it once administered; mutual destruction between admins is possible |
| Kleppmann 2022 | Hash-based ids cost storage; Byzantine peers can still slow correct ones |
| Weidner 2024 | Server rejection ("serialization") defers rebasing to clients and can lock out users under contention; OT-style server transformation costs grow with the square of active users |
| ProseMirror guide | Only one client's changes are accepted per round; others must rebase and retry |
| Firestore docs | Document-lookup limits per rule evaluation; exceeding them is a permission error |

### 3.5 Not found or not verified

- The cost of forking a Loro document to trial-apply an update is documented only as O(n); no measurements were found.
- Whether hosted Google Wave enforced schemas server-side is unknown; the specification says it must, the open-source server did not.
- Wave "issue 109" itself was not fetched.
- Yjs's internal identifier structure and Automerge's per-change inspection API are from recollection; the Automerge binary format was read through a summary.
- Only the abstract-level content of the Jacob and Hartenstein paper was read; the Keyhive notebook was read to entry 08 (11 November 2026) in summary. No Weidner paper on access control specifically was located; his central-server article is the item read.
- Matrix's state resolution algorithm text and the per-version authorisation rules were located but not read in detail.

---

## 4. Tamper-evident history

### 4.1 How Wave did it

**Hashed version.** Every wavelet version is named by a pair (`federation.protodevel`):

```protobuf
message ProtocolHashedVersion {
  required int64 version = 1;
  required bytes history_hash = 2;
}
```

**Algorithm**, from the federation specification (`spec/federation/wavespec.rst`, "hashed-version"):

```
H(0) = the wavelet name
H(n) = SHA256( H(n-1) + delta )[0..20]
```

where `+` is concatenation and `delta` is the protocol-buffer encoding of `ProtocolAppliedWaveletDelta`. The code agrees (`wave/model/version/HashedVersionFactoryImpl.java`, `HashedVersionZeroFactoryImpl.java`; `wave/federation/ProtocolHashedVersionFactory.java`):

- Version zero: the history hash is the UTF-8 bytes of the wavelet name encoded as a URI (`uriCodec.waveletNameToURI(waveletName)`); no hashing.
- Later versions: SHA-256 over the previous history hash followed by the applied-delta bytes, truncated to the first 160 bits (`HASH_SIZE_BITS = 160`, 20 bytes).
- The version number advances by the number of operations applied, not by one per delta: `create(appliedDeltaBytes, hashedVersionAppliedAt, operationsApplied)` returns version `appliedAt + operationsApplied`.

What is hashed is the *applied* delta, which wraps the signed original:

```protobuf
message ProtocolAppliedWaveletDelta {
  required ProtocolSignedDelta signed_original_delta = 1;
  optional ProtocolHashedVersion hashed_version_applied_at = 2;  // set when the delta was transformed
  required int32 operations_applied = 3;
  required int64 application_timestamp = 4;
}
message ProtocolSignedDelta {
  required bytes delta = 1;                 // serialised ProtocolWaveletDelta
  repeated ProtocolSignature signature = 2;
}
message ProtocolSignature {
  required bytes signature_bytes = 1;
  required bytes signer_id = 2;
  required SignatureAlgorithm signature_algorithm = 3;   // SHA1_RSA = 1
}
message ProtocolSignerInfo {
  required HashAlgorithm hash_algorithm = 1;   // SHA256 | SHA512
  required string domain = 2;
  repeated bytes certificate = 3;              // target certificate first
}
```

The chain therefore commits to the original signed bytes, the version each delta was applied at, the operation count and the server's timestamp. `WaveServerImpl` serialises a local delta to bytes exactly once, at signing, with a comment that this must be the only place.

**Use in the client-server protocol.** A submitted `ProtocolWaveletDelta` names its target as a hashed version; the server compares it with the current one, and an equal version number with a different hash is an `InvalidHashException`. `ProtocolSubmitResponse.hashed_version_after_application` gives the client the hashed version it needs for its next submit; `ProtocolWaveletUpdate` carries `resulting_version` and `commit_notice`; `ProtocolOpenRequest.known_wavelet` lets a reconnecting client state the hashed versions it holds (`waveclient-rpc.proto`; client-server whitepaper). The UDW's "seen" state stores a hashed version.

**Use in federation.** History requests name `start-version-hash` and `end-version-hash`; updates carry applied deltas and an optional commit notice. A remote wavelet container recomputes the resulting hashed version of each applied delta, checks that it is applied at the expected hash, and verifies signatures before applying (`box/server/waveserver/RemoteWaveletContainerImpl.java`: `AppliedDeltaUtil.calculateResultingHashedVersion`, the "not applied to the correct hash" check, `certificateManager.verifyDelta`). A signer is identified by the SHA-256 of its certificate chain in PkiPath encoding; the `signer-request` stanza identifies the delta whose signer is wanted by `history-hash` and `version`; a server submitting to a remote host must post its signer information first.

**What signatures were for.** The architecture whitepaper describes the aim: a host cannot claim an operation came from a user on another provider, or in a different context, because each provider signs its users' operations, the signatures travel with them, and every receiving provider verifies them. The federation specification states that the techniques of Kissner and Laurie's "General Verifiable Federation" were not yet fully implemented or incorporated, although certificates were exchanged.

**Was verification enabled in Wave in a Box?**

| Evidence | Finding |
|---|---|
| `wave/config/reference.conf` (master) | `enable_federation : false`; `waveserver_disable_verification : true`; `waveserver_disable_signer_verification : true`; a comment states that Wave in a Box currently has no federation implementation |
| `WaveServerModule.java` | With signer verification disabled, a `DisabledCertPathValidator` is bound instead of `CachedCertPathValidator` |
| `CertificateManagerImpl.java` | Reads `federation.waveserver_disable_verification` and logs when verification is off |
| `box/server/waveserver/` | Both `SigningSignatureHandler` and `NonSigningSignatureHandler` exist |
| `wave-0.4-rc1` | `server.config.example` sets both disable flags to `true`; the build-time defaults in `server-config.xml` set both to `false` |
| History hashes | Computed regardless of these flags; hash mismatches are always errors |

**SupaWave.** Hashing is unchanged. `HashedVersion.of` now treats a null history hash as empty (comment: the server may omit it during deploy or restart). `reference.conf` keeps federation off and both verification flags disabled. Its own review (`docs/wave-federation-draft-review.md`, 27 March 2026) says startup always wires `NoOpFederationModule`, that signing and verification remain RSA/X.509 based, and that moving to Ed25519 keys fetched over HTTPS would mean a new signer representation, verifier path, persistence and rotation model, not only a wire change.

### 4.2 How other systems do it

| System | Structure | What an entry commits to | Who signs | What a verifier can detect | What it cannot detect alone |
|---|---|---|---|---|---|
| Wave | Linear hash chain per wavelet | Previous hash + applied delta bytes | Originating provider signs the delta (RSA, X.509 chain) | Altered, removed or reordered deltas relative to a known hashed version; forged origin (if verification on) | A host showing different histories to parties who never compare |
| Git | DAG of commits | Tree, parent ids, author, committer, message | Optional | Any change to a commit or its ancestors changes its id | Which of two divergent histories is "official" |
| Matrix | Event DAG per room | Content hash; reference hash; `prev_events`, `auth_events` | Origin server (Ed25519) | Modified content (hash check fails → redacted copy used); forged sender server | Withheld events; forks are legal and merged |
| CT / RFC 6962, 9162 | Merkle tree | Leaves; signed tree head (size, root, timestamp) | Log | Inclusion and append-only consistency in O(log n) | Split views, without gossip or witnesses |
| Go checksum DB; C2SP tlog-tiles | Merkle tree served as static tiles | As above; checkpoint is a signed note | Log, optional cosigners | As above; clients compute proofs from tiles | As above; witnesses add cosignatures |
| Sigstore Rekor v2 | Tile-backed transparency log | `hashedrekord`, `dsse` entries | Log; witnessing planned | As above | — |
| Secure Scuttlebutt | Per-author signed chain | `previous` message id, `sequence`, content | Author (Ed25519) | Altered, missing or reordered messages in a feed | A fork is only visible to someone who sees both branches **[recollection]** |
| Hypercore | Append-only log with signed Merkle tree | Tree hash, length, fork id | Writer (Ed25519) | Block integrity; truncation is an explicit, signed fork increment | — |
| p2panda | Per-author log | `backlink` hash, `seq_num`, `payload_hash` | Author | Chain integrity; payload may be deleted while header stays verifiable | — |
| Automerge | Hash DAG of changes | SHA-256 of the change chunk; `deps` list of hashes | Nobody | Missing dependencies; altered change (different hash); document `heads` mismatch | Authorship |
| Loro | Operation DAG keyed by `(peer, counter)` | Not hash-linked | Nobody | Corrupt blob (checksum); conflicting bytes for an existing id (`UsedOpID`) | Authorship; a rewritten history presented to a fresh replica |
| Yjs | Structs keyed by client id and clock **[recollection]** | Not hash-linked | Nobody | — | Authorship; rewriting |

**Git.** Object id = SHA-1 of a header (`<type> <size>\0`) followed by the content; a commit names its tree and parent commits, so any change to a commit or an ancestor yields different ids for every descendant (Pro Git, "Git Objects").

**Matrix.** The content hash (SHA-256 over the event without `unsigned`, `signatures`, `hashes`, in canonical JSON) is stored under `hashes.sha256`; the event is then redacted and signed, so the signature remains checkable on a redacted copy. The reference hash (SHA-256 of the redacted event without `signatures` and `unsigned`) is the event id in later room versions. `prev_events` link events into a DAG; a server lists every event for which it has seen no child. If the content hash check fails, the receiver assumes it was sent a redacted event and keeps its own redacted copy.

**Transparency logs.** RFC 9162 (same tree as RFC 6962):

```
MTH({d[0]}) = HASH(0x00 || d[0])
MTH(D_n)    = HASH(0x01 || MTH(D[0:k]) || MTH(D[k:n]))     k = largest power of two < n
```

An inclusion proof is the sibling path to the root; a consistency proof shows the tree of size m is a prefix of the tree of size n in at most `ceil(log2(n)) + 1` hashes. The signed tree head holds timestamp, tree size and root hash. Russ Cox's "Transparent Logs for Skeptical Clients" describes the client's side: it remembers the latest size and root it has seen and checks that anything newer extends it; hashes are stored in fixed-height tiles so that data never goes stale and can be cached. C2SP `tlog-tiles` fixes the layout: `<prefix>/checkpoint` (mutable) and `<prefix>/tile/<L>/<N>[.p/<W>]` (immutable), full tiles 256 hashes wide (8,192 bytes), SHA-256, RFC 6962 hashing. A checkpoint (`tlog-checkpoint`) is a signed note whose body is origin, tree size and base64 root hash, followed by signature lines; `tlog-witness` and `tlog-cosignature` define how independent witnesses countersign checkpoints. Rekor v2 (general availability announced 10 October 2025) moved to this tile design, removed the by-index and by-hash read APIs and the search index, returns inclusion proofs at upload time, batches writes, and reduced entry types to `hashedrekord` and `dsse`.

**Secure Scuttlebutt.** Message fields, all required: `previous`, `author`, `sequence`, `timestamp`, `hash` (the string `sha256`), `content`, `signature`. The signature is Ed25519 over the canonical JSON without the signature; the message id is the SHA-256 of the canonical JSON including it. `sequence` starts at 1 and increases by one; `previous` must be the id of the prior message.

**Hypercore.** README: an append-only log secured by signed Merkle trees; `core.treeHash(length)`; `core.signable(length, fork)` encodes key, tree hash, length and fork; `core.truncate(newLength)` shortens the log and by default raises the fork id by one.

**p2panda.** `Header` fields: `version`, `verifying_key`, `signature`, `payload_size`, `payload_hash`, `seq_num`, `backlink`, `extensions` (`p2panda-core/src/operation/header.rs`). The source comment explains that keeping the payload hash in the header lets the payload be deleted while the header's signature stays checkable.

**Automerge.** A change's hash is the SHA-256 of its change chunk (type byte, length, contents; computed over the uncompressed form); the first four bytes double as the chunk checksum; `Dependencies` is a list of 32-byte hashes; a document chunk stores `Heads`, and a reader must rebuild and re-hash the change graph and abort on mismatch. The format has no signature field.

### 4.3 CRDT-specific notes

- Loro's update and snapshot blobs carry a checksum for corruption detection, not authentication, and changes are identified by `(peer, counter)` with `deps` as frontiers of such ids (`ChangeMeta`), not by content hash. Kleppmann's 2022 paper explains why (node, counter) identifiers and version vectors do not survive a peer that sends different content under one id; Loro's `UsedOpID` error catches that case only on a replica that already holds one of the variants.
- The earlier validation report records that Ratatoskr's log stores bytes re-exported by Loro, not the bytes received, and infers that a fresh export need not match the received bytes; no Loro documentation promising byte-stable exports was found in this session. Hash chains and signatures in every system above are over exact bytes: Wave signs and hashes the serialised delta and serialises it once.
- Hash-chaining a server-ordered log (Wave, ProseMirror-style authority, transparency logs) relies on a single sequencer; hash DAGs (Matrix, Automerge, Kleppmann) do not, and accept multiple heads.
- Matrix and p2panda separate "content hash" from the signed envelope so content can be removed (redaction, payload deletion) without breaking verification. Wave's chain hashes whole applied deltas and has no equivalent.

### 4.4 Rust building blocks (crates.io, 27 December 2026)

| Crate | Version (released) | Licence as declared | Purpose | Note |
|---|---|---|---|---|
| `sha2` | 0.11.3 (2026-11-30) | MIT OR Apache-2.0 | SHA-2 | RustCrypto |
| `blake3` | 1.8.9 (2026-12-01) | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | BLAKE3 | CC0 is a public-domain dedication, not MIT/Apache/BSD; Apache-2.0 is offered as an alternative |
| `digest` | 0.11.3 (2026-05-03) | MIT OR Apache-2.0 | Hash traits | |
| `sha3` | 0.12.0 (2026-05-15) | MIT OR Apache-2.0 | SHA-3 | |
| `hmac` | 0.13.0 (2026-03-29) | MIT OR Apache-2.0 | HMAC | |
| `ed25519-dalek` | 3.0.0 (2026-07-06) | BSD-3-Clause | Ed25519 signing and verification | |
| `ed25519` | 3.0.0 (2026-05-03) | Apache-2.0 OR MIT | Ed25519 signature types | |
| `p256` | 0.14.0 (2026-07-03) | Apache-2.0 OR MIT | NIST P-256 | |
| `ring` | 0.17.14 (2025-03-11) | Apache-2.0 AND ISC | Hashing, signatures, AEAD | ISC is a permissive BSD-style licence; the last release is 21 months old |
| `aws-lc-rs` | 1.20.0 (2026-12-12) | ISC AND (Apache-2.0 OR ISC) | Same API family as ring, on AWS-LC | Builds a C library; the declared expression covers the Rust crate, and the bundled AWS-LC carries its own notices (not examined) |
| `rustls-webpki` | 0.103.17 (2026-11-12) | ISC | X.509 path validation | |
| `ct-merkle` | 0.3.0 (2026-05-23) | MIT/Apache-2.0 | RFC 6962-style Merkle tree with inclusion and consistency proofs | |
| `rs_merkle` | 1.5.0 (2025-02-24) | Apache-2.0/MIT | General Merkle tree | Not RFC 6962-specific |
| `merkle-log` | 0.0.9 (2023-10-01) | MIT OR Apache-2.0 | Merkle log | No release in three years |
| `merkletree` | 0.23.2 (2026-11-27) | BSD-3-Clause | Merkle tree (Filecoin) | |
| `merkle-cbt` | 0.3.2 (2022-02-08) | MIT | Complete binary Merkle tree | No release since 2022 |
| `tlog_tiles` | 0.2.0 (2025-04-18) | BSD-3-Clause | C2SP tlog-tiles (Cloudflare `azul`) | |
| `signed_note` | 0.2.0 (2025-04-18) | BSD-3-Clause | C2SP signed notes / checkpoints | |
| `static-ct-api` | 0.2.0 (2025-04-18) | BSD-3-Clause | Static CT API | |
| `sigstore` | 0.16.0 (2026-12-17) | Apache-2.0 | Sigstore client including Rekor | |
| `p2panda-core` | 0.8.3 (workspace `Cargo.toml`) | MIT OR Apache-2.0 | Signed append-only operation logs | APIs declared unstable |
| `automerge` | 0.13.0 (2026-12-18) | MIT | Hash-linked changes | |
| `yrs` | 0.28.2 (2026-11-19) | MIT | Yjs port | |
| `loro` | 1.21.3 (2026-12-24) | MIT | | |

Keyhive's workspace is Apache-2.0 (repository `LICENSE`) and pre-alpha; its crates were not looked up on crates.io. No crate named `transparency-log` exists (404). None of the crates above declares a copyleft licence.

### 4.5 Documented trade-offs

| Source | Trade-off or problem |
|---|---|
| Wave federation spec | The verifiable-federation design was "not yet fully implemented"; signing details were still to be added |
| Wave proto | Only `SHA1_RSA` is defined as a signature algorithm; signer identity depends on X.509 chains |
| SupaWave federation review | Replacing certificates with HTTPS-fetched Ed25519 keys touches signer representation, verification, persistence and rotation; the current server ships with federation as a no-op |
| Wave in a Box config | Verification off by default, and the shipped comment says there is no federation implementation |
| RFC 9162; Cox | A log can show different views to different clients; detection needs clients, monitors or witnesses to compare; a signed head makes the inconsistency undeniable but does not prevent it |
| Cox | Writing is inherently centralised (dense sequence numbers); tiles trade storage for extra read I/O (up to half a tile to recover an omitted hash) |
| Rekor v2 announcement | Batching makes uploads take seconds; online proof and search APIs were removed to cut operating cost; clients must keep the proof they get at upload |
| Kleppmann 2022 | Hash identifiers enlarge metadata; signatures are optional for convergence and only add authentication |
| Keyhive threat model | Causal ordering cannot distinguish late from back-dated operations; a timestamping or anchoring service is needed for that |
| SSB protocol guide | A feed is append-only: a posted message cannot be modified |
| Hypercore README | Truncation is permitted but changes the fork id, which must increase monotonically |
| Matrix spec | Hash failure is treated as "we were given a redacted copy", so content integrity failure degrades to redaction instead of rejection |
| Loro docs | The checksum guards against corruption in transit or storage, not against a deliberate author |

### 4.6 Not found or not verified

- The Kissner and Laurie "General Verifiable Federation" paper was not retrieved; only the federation spec's reference to it.
- Whether hosted Google Wave ran with delta verification enabled is not documented in the sources read.
- RFC 6962 itself was not fetched; its tree hashing is reported via RFC 9162 and C2SP `tlog-tiles`, which state they use the same definitions. RFC 9162 sections on monitors, auditing and misbehaving logs were beyond the fetched portion.
- The Go checksum database endpoints (`go.dev/ref/mod`) were beyond the fetched portion; the design is reported from Cox's article and C2SP.
- SSB fork handling, Yjs's identifier structure, and Hypercore internals beyond its README are from recollection or not covered.
- `ssbc/ssb-spec` could not be cloned (the repository asked for credentials).
- AWS-LC's bundled C-library licences and `ring`'s current maintenance status were not examined beyond the crates.io metadata.

---

## Sources

**Wave (cloned)**
- `github.com/apache/incubator-retired-wave`, master `e4cb87f` (2018-01-27). Files cited: `wave/model/supplement/{WaveletBasedSupplement,SupplementImpl,SupplementedWaveImpl,PrimitiveSupplement,ThreadState}.java`; `wave/model/schema/supplement/UserDataSchemas.java`; `wave/model/schema/conversation/ConversationSchemas.java`; `wave/model/adt/docbased/DocumentBasedMonotonicMap.java`; `wave/client/wave/LocalSupplementedWaveImpl.java`; `wave/client/wavepanel/impl/reader/Reader.java`; `wave/model/conversation/{DocumentBasedManifest,DocumentBasedManifestBlip,DocumentBasedManifestThread,WaveletBasedConversationBlip,WaveletBasedConversationThread,ConversationBlip,ConversationThread,Blips}.java`; `wave/model/document/operation/impl/DocOpValidator.java`; `wave/model/document/operation/automaton/{DocOpAutomaton,DocumentSchema}.java`; `wave/model/document/indexed/IndexedDocumentImpl.java`; `wave/model/operation/wave/{AddParticipant,RemoveParticipant}.java`; `wave/model/version/{HashedVersionFactoryImpl,HashedVersionZeroFactoryImpl}.java`; `wave/federation/ProtocolHashedVersionFactory.java`; `wave/model/id/{IdUtil,IdConstants}.java`; `box/server/waveserver/{WaveServerImpl,LocalWaveletContainerImpl,WaveletContainerImpl,RemoteWaveletContainerImpl,CertificateManagerImpl,WaveServerModule,WaveDigester}.java`; `box/server/frontend/ClientFrontendImpl.java`; `box/server/util/WaveletDataUtil.java`; `box/webclient/client/StageTwoProvider.java`; `wave/src/proto/proto/org/waveprotocol/wave/federation/federation.protodevel`; `wave/src/proto/proto/org/waveprotocol/box/common/comms/waveclient-rpc.proto`; `wave/config/reference.conf`.
- Same repository, tag `wave-0.4-rc1`: `spec/conversation/convspec.rst`; `spec/federation/wavespec.rst`; `whitepapers/google-wave-architecture/google-wave-architecture.rst`; `whitepapers/client-server-protocol/client-server-protocol.rst`; `whitepapers/access-control/access-control.rst`; `server.config.example`; `server-config.xml`.
- `github.com/vega113/supawave`, `7b3897d` (2026-12-24): same packages; `wave/model/supplement/PublicWaveReadStateBootstrap.java`; `wave/model/conversation/quasi/`; `docs/wave-federation-draft-review.md`; `docs/superpowers/plans/2026-03-18-unopened-shared-wave-unread-plan.md`; `wave/config/reference.conf`.
- code.google.com archive, wave-protocol issue 264 (search excerpt only): https://code.google.com/archive/p/wave-protocol/issues/264

**Matrix**
- `github.com/matrix-org/matrix-spec` `a54c00c` (2026-12-19): `content/client-server-api/modules/{receipts,read_markers,threading}.md`; `content/server-server-api.md`; `content/rooms/v12.md`. Rendered spec reports v1.20: https://spec.matrix.org/latest/client-server-api/
- `github.com/matrix-org/matrix-spec-proposals` `e0a9359` (2026-11-23): `proposals/3440-threading-via-relations.md`, `proposals/3771-read-receipts-for-threads.md`.

**Mail**
- RFC 7162 (CONDSTORE, QRESYNC): https://www.rfc-editor.org/rfc/rfc7162.html
- RFC 8621 (JMAP Mail): https://www.rfc-editor.org/rfc/rfc8621.html
- RFC 5256 (SORT and THREAD): https://www.rfc-editor.org/rfc/rfc5256.html
- jwz, "Message Threading" (not fetchable): https://www.jwz.org/doc/threading.html

**Chat and forum systems**
- Slack: https://docs.slack.dev/messaging/retrieving-messages/ ; https://docs.slack.dev/reference/methods/conversations.mark
- Discord, "Why Discord is switching from Go to Rust": https://discord.com/blog/why-discord-is-switching-from-go-to-rust
- `github.com/zulip/zulip` `c34b907` (2026-12-25): `docs/subsystems/{unread_messages,pointer,sending-messages}.md`; `zerver/models/messages.py`; `zerver/lib/message.py`.
- `github.com/discourse/discourse` `0251c03` (2026-12-25): `app/models/{topic_user,post_timing,post}.rb`.
- Google Drive API comments: https://developers.google.com/workspace/drive/api/guides/manage-comments
- Notion comments: https://developers.notion.com/docs/working-with-comments

**CRDT libraries**
- `loro` 1.21.3, `loro-internal` 1.21.3, `loro-common` 1.21.2 crate sources (local cargo registry).
- `github.com/loro-dev/loro-docs` `d28df9b` (2026-12-26): `pages/docs/tutorial/{tree,ephemeral,persistence}.mdx`; `pages/docs/concepts/{when_not_crdt,import_status,cursor_stable_positions,peerid_management}.mdx`; `pages/blog/{movable-tree,crdt-is-not-enough,loro-protocol}.mdx`.
- `github.com/yjs/docs` `188dd98` (2026-07-15): `api/{faq,relative-positions,about-awareness,subdocuments}.md`. `github.com/yjs/y-protocols` `73b2ff7` (2026-05-05): `PROTOCOL.md`.
- `github.com/automerge/automerge.github.io` `152bfc8` (2026-12-22): `content/docs/reference/subduction/sync-policy.md`, `content/docs/reference/repositories/ephemeral.md`. Binary format: https://automerge.org/automerge-binary-format-spec/

**Access control and validation**
- Kleppmann, "Making CRDTs Byzantine Fault Tolerant", PaPoC 2022: https://martin.kleppmann.com/papers/bft-crdt-papoc22.pdf
- Kleppmann, PaPoC 2025 keynote abstract: https://martin.kleppmann.com/2025/03/31/papoc-keynote-byzantine.html
- Jacob and Hartenstein, CODASPY 2025: https://publikationen.bibliothek.kit.edu/1000182337
- Jacob, Stuber and Hartenstein, "Towards System-Oriented Formal Verification of Local-First Access Control" (seen in search results only): https://arxiv.org/abs/2604.23560
- Dougal, "ERA: Epoch-Resolved Arbitration for Duelling Admins in Group Management CRDTs": https://arxiv.org/abs/2601.22963
- Kuessner et al., "GUARDTs": https://arxiv.org/abs/2611.08083
- `github.com/inkandswitch/keyhive` `527c0fe` (2026-12-15): `README.md`, `design/convergent_capabilities.md`, `design/threat_model.md`, `design/keyline/README.md`. Notebook: https://www.inkandswitch.com/keyhive/notebook/
- `github.com/p2panda/p2panda` `e7228b9` (2026-12-25): `p2panda-auth/README.md`, `p2panda-core/src/operation/header.rs`.
- Weidner, "Architectures for Central Server Collaboration": https://mattweidner.com/2024/06/04/server-architectures.html
- `github.com/ProseMirror/website` `a16b4ec` (2026-04-01): `markdown/guide/collab.md`; `prosemirror-transform/src/step.ts`; `prosemirror-model/src/node.ts`.
- Firestore rules conditions: https://firebase.google.com/docs/firestore/security/rules-conditions

**Verifiable history**
- RFC 9162: https://www.rfc-editor.org/rfc/rfc9162.html
- Cox, "Transparent Logs for Skeptical Clients": https://research.swtch.com/tlog
- `github.com/C2SP/C2SP` `0364964` (2026-12-04): `tlog-tiles.md`, `tlog-checkpoint.md`, `tlog-witness.md`.
- `github.com/sigstore/rekor-tiles` `a529afe` (2026-12-23): `README.md`. Rekor v2 GA: https://blog.sigstore.dev/rekor-v2-ga/
- Scuttlebutt protocol guide: https://ssbc.github.io/scuttlebutt-protocol-guide/
- `github.com/holepunchto/hypercore` `3756655` (2026-12-22): `README.md`.
- Pro Git, "Git Objects": https://git-scm.com/book/en/v2/Git-Internals-Git-Objects
- crates.io API, queried 27 December 2026 (UTC), for every crate in section 4.4.

**Local context (read only)**
- `/home/claude/reports/Wave fidelity validation.md`; `/home/claude/ratatoskr/crates/toskr-wave/src/lib.rs`.
