# Rust ecosystem (December 2026) for a combined Wave-style collaboration + Hula/Bongo-style mail/calendar server

Method note: version numbers, dates and licenses below were read from the crates.io JSON API (`https://crates.io/api/v1/crates/<name>`) between 2026-10-26 and 2026-12-18 (the fetch tool served stored copies of some pages; where a copy was more than about three weeks old this is flagged). "Latest" means `max_stable_version` at the time of the copy. Project status facts come from the project's own repository or site. Anything not verified from a page is in a Gaps list, not in Cited Findings.

## 1. Real-time collaboration engines (OT and CRDT crates; Wave-style OT vs CRDT for federation)

### Takeaway
Three Rust engines are actively released and usable today: Loro (1.19.1, MIT), yrs (0.28.2, MIT) and Automerge (0.12.0, MIT). Loro is the only one whose own documentation makes history checkout/time travel a first-class, cheap feature alongside Peritext-style rich text, which is the closest match to Wave playback. diamond-types (by ex-Wave engineer Joseph Gentle) is still plain-text only with a 2022 crates.io release; cola and operational-transform are effectively unmaintained.

### Cited Findings

Versions, dates, licenses
- yrs: latest 0.28.2, published 2026-11-19, MIT, 5.8M total downloads / 2.5M recent — [crates.io API: yrs](https://crates.io/api/v1/crates/yrs)
- loro: latest 1.19.1, published 2026-11-24, MIT, 1.34M total / 767k recent downloads; only 1.9.0 yanked — [crates.io API: loro](https://crates.io/api/v1/crates/loro)
- automerge: latest 0.12.0, published 2026-09-16, MIT, 919k total / 374k recent downloads — [crates.io API: automerge](https://crates.io/api/v1/crates/automerge)
- diamond-types: latest crates.io release 1.0.0 dated 2022-08-25, ISC license; README says this version "only supports plain text editing" — [docs.rs: diamond-types](https://docs.rs/crate/diamond-types/latest)
- diamond-types repo: 1,295 commits, 1.9k stars, not marked archived, described as work in progress; JSON-style types are being developed on a `more_types` branch; WASM npm packages `diamond-types-node` and `diamond-types-web` exist (page copy dated 2026-11-03; last-commit date not visible) — [GitHub: josephg/diamond-types](https://github.com/josephg/diamond-types)
- cola-crdt: latest 0.1.1, published 2023-09-02, MIT, 3,427 total downloads, 55 recent; plain-text CRDT — [crates.io API: cola-crdt](https://crates.io/api/v1/crates/cola-crdt)
- operational-transform: latest 0.6.1, published 2022-02-12, MIT, 86k total downloads — [crates.io API: operational-transform](https://crates.io/api/v1/crates/operational-transform)

yrs / Yjs
- yrs is a Rust port of Yjs that aims for behaviour and binary-protocol compatibility with Yjs, so Yjs and yrs peers interoperate; the repo also ships `yffi` (C FFI) and `ywasm` (WASM/JS) wrappers — [GitHub: y-crdt](https://github.com/yjs/yrs)
- yrs supports both Yjs update binary formats v1 and v2 — [docs.rs: yrs 0.27.4](https://docs.rs/crate/yrs/0.27.4)
- The current default ClientID is 53-bit; a `small-client` feature exists for compatibility with yrs 0.26 and below and Yjs before v14 (i.e. a wire-level compatibility switch teams must be aware of). A `sync` feature makes observers Send+Sync for multithreaded servers; `weak` enables weak references/quotations — [docs.rs: yrs](https://docs.rs/yrs/latest/yrs/)
- yrs text supports formatting attributes and embedded content, and XML fragment/element/text types (the structure ProseMirror bindings map to) — [docs.rs yrs lib.rs](https://docs.rs/yrs/latest/src/yrs/lib.rs.html), [GitHub: y-crdt](https://github.com/yjs/yrs)
- yrs has a `skip_gc` document option (default false); history retention depends on disabling GC — [docs.rs: yrs doc.rs](https://docs.rs/yrs/0.25.0/aarch64-apple-darwin/src/yrs/doc.rs.html)
- Yjs maintainers' guidance: to revert a document to a previous state you compute the diff and apply it manually to the latest document; snapshot restore yields a separate document rather than rewinding the live one — [discuss.yjs.dev: Snapshots, Syncing, and History](https://discuss.yjs.dev/t/snapshots-syncing-and-history/1083/2), [discuss.yjs.dev: recover to specified version](https://discuss.yjs.dev/t/how-to-recover-to-the-specify-version/2301/5)
- Server-side sync crates around yrs: y-sweet 0.9.1 (MIT, standalone Yjs server with persistence and auth, last release 2025-09-16) — [crates.io API: y-sweet](https://crates.io/api/v1/crates/y-sweet); yrs-warp 0.9.0 (MIT, last release 2025-07-21) — [crates.io API: yrs-warp](https://crates.io/api/v1/crates/yrs-warp); yrs-axum 0.8.2 (axum WebSocket transport for the y-sync protocol) — [docs.rs: yrs-axum](https://docs.rs/crate/yrs-axum/latest/source/README.md); siphonophore 0.2.x (Yjs sync server built on kameo actors + yrs + axum, multiplexes documents on one WebSocket) — [docs.rs: siphonophore](https://docs.rs/crate/siphonophore/0.2.0); hocuspocus-rs 0.1.x (BSD-3-Clause, Hocuspocus V2 protocol with optional rusqlite persistence, pinned to axum 0.7) — [docs.rs: hocuspocus-rs](https://docs.rs/crate/hocuspocus-rs/0.1.2/source/Cargo.toml)

Loro
- Loro 1.0 (announced 2024-10-23) declared a stable encoding format, 10-100x faster document import and "advanced version control"; usable from Rust, JS (WASM) and Swift — [Loro blog index](https://loro.dev/blog), [Loro 1.0 post](https://loro.dev/blog/v1.0)
- Rich text is a Peritext-like CRDT; text/list use the Fugue algorithm to avoid interleaving; also movable tree, movable list and LWW map containers — [Loro 1.0 post](https://loro.dev/blog/v1.0), [Loro README](https://raw.githubusercontent.com/loro-dev/loro/main/README.md)
- Rust API exposes `checkout` to any `Frontiers` (read-only time travel), `checkout_to_latest`, `UndoManager`, version vectors, and document forking — [docs.rs: loro](https://docs.rs/loro/=1.16.2/)
- Loro's team reports time-travelling a document with 360,000+ operations using 8.4 MB of memory to load full history and play it back, with the whole history stored in 361 KB — [Loro open-source announcement (mirror)](https://github.com/guevara/read-it-later/issues/10701), original at [loro.dev](https://loro.dev/blog/loro-now-open-source)
- Loro 1.0 benchmark claim (vendor's own): loading a document with millions of operations went from 16 ms to 1 ms, and 0.37 ms using the shallow-snapshot format — [Loro 1.0 release (Chinese translation)](https://juejin.cn/post/7429236141746896907)
- Loro states it is "not a strict implementation" of Eg-walker but that its architecture draws heavily on it (store simple indices, replay history when needed) — [Loro docs: Event Graph Walker](https://loro.dev/docs/advanced/event_graph_walker)
- Third-party evidence of Loro's history API being used server-side: an Elixir NIF binding added time-travel, `fork_at` and history-compaction functions in May 2026 — [GitHub: bmalum/loro_ex releases](https://github.com/bmalum/loro_ex/releases)

Automerge
- Automerge 3.0's headline change is memory: pasting Moby Dick consumed about 700 MB in Automerge 2 and about 1.3 MB in Automerge 3; Automerge keeps full document history by design — [Automerge 3.0 announcement](https://automerge.org/blog/automerge-3/)
- In Automerge 3 the old Text API is gone and collaborative strings are plain strings — [Automerge 2-to-3 migration guide](https://automerge.org/docs/migrating-from-automerge-2-to-automerge-3)
- The Rust `automerge_repo` crate's disk layout and WebSocket sync protocol are NOT compatible with the JavaScript automerge-repo; a separate Rust crate, `samod`, targets JS compatibility (samod 0.12.0 depends on automerge 0.10, axum 0.8.4, tokio-tungstenite 0.27) — [lib.rs: automerge_repo](https://lib.rs/crates/automerge_repo), [docs.rs: samod Cargo.toml](https://docs.rs/crate/samod/0.12.0/source/Cargo.toml)

OT vs CRDT and Joseph Gentle's views
- In "I was wrong. CRDTs are the future" (26 Sep 2020) Gentle, who worked on Google Wave and later wrote ShareJS, says OT needs a centralized server to globally order operations, that Wave's OT federation scheme was complex and buggy, and that improved CRDT speed/size removed his objections; his own Rust CRDT prototype handled about 6 million edits per second — [josephg.com: CRDTs are the future](https://josephg.com/blog/crdts-are-the-future/)
- Eg-walker paper (Gentle and Kleppmann, EuroSys 2025, arXiv 2409.14252): OT is slow to merge long-diverged branches, CRDTs are slow to load and memory-hungry; Eg-walker uses an order of magnitude less steady-state memory than existing CRDTs, loads orders of magnitude faster, and merges long-running branches orders of magnitude faster than OT; it targets peer-to-peer use without a central server. The paper won a best-artifact award — [arXiv abstract](https://arxiv.org/abs/2409.14252), [Kleppmann publication page](https://martin.kleppmann.com/2025/04/02/eg-walker-collaborative-text.html)
- diamond-types is the reference Rust implementation cited by the paper, with a TypeScript reference implementation alongside — [arXiv PDF references](https://arxiv.org/pdf/2409.14252)

### Inferences
- For Wave-style playback, Loro is the lowest-risk fit: history checkout is an advertised API with published memory numbers, the encoding has been declared stable since 1.0, and release cadence is high (1.0 in Oct 2024 to 1.19 in Nov 2026). With yrs, playback requires running with GC disabled and building replay from stored updates/snapshots; the Yjs forum guidance shows this is workable but not turnkey.
- yrs has the largest editor-binding ecosystem and download base; its "0.x" version number understates maturity, but the 53-bit client-ID change shows wire-affecting defaults still move.
- A federated design favours CRDT/event-graph approaches: Gentle's first-hand account is that OT's central-ordering requirement was exactly what made Wave federation painful. A server can still act as the persistence and access-control point without being the ordering authority.
- diamond-types is a strong algorithmic reference but not a product dependency: plain text only on its released version, and no crates.io release since 2022.
- Hand-rolled OT (the `operational-transform` crate, unreleased since 2022) would be a research project rather than reuse.

### Gaps
- No neutral, current head-to-head benchmark (e.g. the dmonad/crdt-benchmarks repo) was fetched; the performance numbers above are each vendor's own claims.
- Loro wire-protocol compatibility guarantees across 1.x minors were not verified beyond the 1.0 "stable encoding" statement.
- diamond-types last-commit date could not be read from the fetched page.
- Automerge's current rich-text (marks/blocks) feature detail and its time-travel API surface in 0.12 were not verified.

## 2. Async runtime and web stack

### Takeaway
The tokio/hyper/tower/axum stack is current and actively released in December 2026; all MIT. HTTP/3 remains the soft spot: the `h3` crate is still 0.0.x with no release since May 2025, while quinn (QUIC) and wtransport (WebTransport) are maintained.

### Cited Findings
- tokio 1.54.2, published 2026-12-11, MIT, MSRV Rust 1.85 — [crates.io API: tokio](https://crates.io/api/v1/crates/tokio)
- axum 0.8.9, published 2026-04-14, MIT; no newer pre-release listed — [crates.io API: axum](https://crates.io/api/v1/crates/axum)
- axum 0.8.0 was announced 2025-01-01; it changed path-parameter syntax to `/{id}` and made WebSocket `Message` use `Bytes` — [Tokio blog](https://tokio.rs/blog/2025-01-01-announcing-axum-0-8-0), [axum 0.8.0 release notes](https://newreleases.io/project/github/tokio-rs/axum/release/axum-v0.8.0)
- hyper 1.13.1, published 2026-12-07, MIT — [crates.io API: hyper](https://crates.io/api/v1/crates/hyper)
- tower 0.5.3, published 2026-01-12, MIT — [crates.io API: tower](https://crates.io/api/v1/crates/tower)
- tonic 0.14.10, published 2026-12-10, MIT — [crates.io API: tonic](https://crates.io/api/v1/crates/tonic)
- tokio-tungstenite 0.30.0, published 2026-07-11, MIT — [crates.io API: tokio-tungstenite](https://crates.io/api/v1/crates/tokio-tungstenite)
- quinn 0.11.12, published 2026-09-14, MIT OR Apache-2.0 — [crates.io API: quinn](https://crates.io/api/v1/crates/quinn)
- h3 0.0.8, published 2025-05-06, MIT ("An async HTTP/3 implementation") — [crates.io API: h3](https://crates.io/api/v1/crates/h3)
- wtransport 0.7.2, published 2026-08-11, MIT OR Apache-2.0 (WebTransport over HTTP/3) — [crates.io API: wtransport](https://crates.io/api/v1/crates/wtransport)

### Inferences
- axum 0.8 with its built-in `ws` extractor over tokio is the default choice; every yrs/Loro/Automerge sync-server crate found in this research (yrs-axum, siphonophore, hocuspocus-rs, samod) integrates with axum.
- WebSocket should be the baseline real-time transport; WebTransport/HTTP3 is an optional later addition given h3's 0.0.x status.
- tonic is only relevant if internal services are split into separate processes speaking gRPC.

### Gaps
- Whether axum 0.9 is in development was not verified (crates.io shows no pre-release).
- hyper's native HTTP/3 status was not checked beyond the h3 crate version.

## 3. Mail in Rust (Stalwart and reusable crates; alternatives; licensing)

### Takeaway
Stalwart (v1.0.x since October 2026) already is an all-in-one Rust mail and collaboration server, AGPL-3.0 with a proprietary enterprise license; it ships no webmail. Its parsing/auth/sending crates are permissively licensed (Apache-2.0 OR MIT) and are the realistic building blocks, with the notable exception of `sieve-rs`, which is AGPL-3.0-only. Protocol server state machines (IMAP, JMAP, SMTP reception) are not available as permissive standalone crates from Stalwart; duesee's imap-codec/imap-next cover IMAP wire handling.

### Cited Findings

Stalwart server
- Releases: v1.0.0 on 2026-10-26 (new database layout; v0.16.x cannot upgrade in place and needs a migration tool; attachment full-text search; JMAP for Calendars updated to draft-33, JMAP for File Storage to draft-18; test suites made private while source stays AGPL-3.0), v1.0.1 on 2026-10-28, v1.0.2 on 2026-11-02 (OpenPGP RFC 9580, S/MIME, encryption gateway) (page copy dated 2026-11-03) — [GitHub: stalwart releases](https://github.com/stalwartlabs/stalwart/releases)
- Protocols: JMAP, IMAP4 (rev2/rev1), POP3, SMTP, ManageSieve, CalDAV, CardDAV, WebDAV — [GitHub: stalwartlabs/stalwart](https://github.com/stalwartlabs/stalwart)
- Collaboration features: CalDAV with scheduling and JMAP for Calendars; CardDAV and JMAP for Contacts; WebDAV and JMAP for File Storage — [Stalwart overview (Algolia index of repo)](https://docsearch.algolia.com/mcp/docs/repo/stalwartlabs/stalwart)
- Storage backends: RocksDB, FoundationDB, PostgreSQL, MySQL, SQLite, S3-compatible, Azure, Redis; built-in full-text search in 17 languages — [Stalwart README v1.0.1](https://raw.githubusercontent.com/stalwartlabs/stalwart/v1.0.1/README.md)
- License: dual AGPL-3.0 / Stalwart Enterprise License (SELv2); about 85% of features are AGPL; enterprise-only items include multi-tenancy, SCIM, sharded storage, live telemetry; AI features are enterprise-only as of 1.0 — [GitHub: stalwartlabs/stalwart](https://github.com/stalwartlabs/stalwart), [GitHub: stalwart releases](https://github.com/stalwartlabs/stalwart/releases)
- No webmail client: the repo lists a web admin UI and a self-service account portal only; 15.4k stars; pull requests limited to vouched contributors, bug fixes and translations only — [GitHub: stalwartlabs/stalwart](https://github.com/stalwartlabs/stalwart)
- Cluster coordination since 0.12 uses Eclipse Zenoh for small deployments, or Kafka/Redpanda/NATS/Redis for larger ones — [heise: Stalwart 0.12](https://heise.de/-10403990)
- Calendar/contacts work was funded by an NLnet grant — [Stalwart blog: NLnet grant](https://stalw.art/blog/nlnet-grant-collaboration)
- A third-party webmail for Stalwart exists: Bulwark Webmail (Next.js + JMAP, AGPL-3.0) — [GitHub: bulwarkmail/webmail](https://github.com/bulwarkmail/webmail)
- A maintained fork, `stalwart-lite` 0.15.6, is published on crates.io (AGPL-3.0), showing the server builds with selectable backend features (`sqlite postgres mysql rocks s3 redis azure nats enterprise`) — [docs.rs: stalwart-lite](https://docs.rs/crate/stalwart-lite/latest/source/README.md)

Stalwart Labs crates
- mail-parser 1.0.2, 2026-11-23, Apache-2.0 OR MIT, 6.4M downloads — [crates.io API: mail-parser](https://crates.io/api/v1/crates/mail-parser)
- mail-builder 2.0.1, 2026-11-02, Apache-2.0 OR MIT — [crates.io API: mail-builder](https://crates.io/api/v1/crates/mail-builder)
- mail-auth 0.15.1, 2026-10-30, Apache-2.0 OR MIT (DKIM, ARC, SPF, DMARC) — [crates.io API: mail-auth](https://crates.io/api/v1/crates/mail-auth)
- mail-send 0.6.2, 2026-08-18, Apache-2.0 OR MIT (copy dated 2026-10-26) — [crates.io API: mail-send](https://crates.io/api/v1/crates/mail-send)
- smtp-proto 0.2.5, 2026-10-01, Apache-2.0 OR MIT ("SMTP protocol parser") — [crates.io API: smtp-proto](https://crates.io/api/v1/crates/smtp-proto)
- sieve-rs 0.7.3, 2026-08-18, AGPL-3.0-only — [crates.io API: sieve-rs](https://crates.io/api/v1/crates/sieve-rs)
- jmap-client 0.4.5, 2026-11-29, Apache-2.0 OR MIT (client library, not a server) — [crates.io API: jmap-client](https://crates.io/api/v1/crates/jmap-client)

Other Rust mail components
- imap-codec: latest stable 1.0.0; newest pre-release 2.0.0-alpha.9 published 2026-07-19; MIT OR Apache-2.0 (copy dated 2026-10-26) — [crates.io API: imap-codec](https://crates.io/api/v1/crates/imap-codec)
- imap-next 0.3.4, 2026-02-18, MIT OR Apache-2.0 ("thin sans I/O abstraction over IMAP's distinct protocol flows") — [crates.io API: imap-next](https://crates.io/api/v1/crates/imap-next)
- lettre 0.11.26, 2026-12-09, MIT (SMTP client/sending) — [crates.io API: lettre](https://crates.io/api/v1/crates/lettre)
- samotop 0.13.2, last release 2022-01-30, MIT OR Apache-2.0, built on async-std (not tokio) — [crates.io API: samotop](https://crates.io/api/v1/crates/samotop)
- mailin 0.6.5, last release 2024-08-31, MIT OR Apache-2.0 ("library for writing SMTP servers") — [crates.io API: mailin](https://crates.io/api/v1/crates/mailin)

### Inferences
- Three realistic strategies: (a) run Stalwart unmodified beside the Wave-style server and talk to it over JMAP/CalDAV (keeps AGPL at arm's length as a separate program, loses the "single deliverable" goal); (b) fork or link Stalwart, which makes the combined server AGPL-3.0 (network-use source disclosure) unless an enterprise license is bought; (c) compose the permissive crates (mail-parser, mail-builder, mail-auth, mail-send, smtp-proto, imap-codec/imap-next, calcard) and write the SMTP/IMAP/JMAP session logic and storage in-house.
- Option (c) is far more realistic than writing protocol code from scratch: message parsing, MIME building, DKIM/SPF/DMARC/ARC, SMTP grammar and IMAP grammar are all covered by maintained, permissively licensed crates. What is not covered is the server behaviour (mailbox state, IMAP IDLE/CONDSTORE semantics, queueing/retry, spam filtering).
- Sieve filtering via sieve-rs would by itself pull AGPL-3.0-only obligations into the binary; a permissive project must omit it or isolate it.
- samotop (2022, async-std) and mailin (2024) should be treated as stale; lettre is healthy but only for outbound submission.
- Stalwart's "all-in-one, pluggable store, single binary" design is the closest living analogue to Hula's goals and is the main architectural reference, including its choice to leave webmail to third parties.

### Gaps
- The individual license of each crate inside the Stalwart workspace (e.g. its internal IMAP/JMAP/SMTP server crates) was not inspected; assumed covered by the repo's AGPL/SEL dual license.
- Himalaya/pimalaya libraries were not researched (they are client-side).
- Stalwart's default store for a fresh single-node install was not stated on the fetched pages.
- Whether Stalwart's 1.0 embeds as a library (public API stability) was not verified.

## 4. Calendar and contacts

### Takeaway
Parsing and conversion are well covered by permissive crates (Stalwart's `calcard`, and `icalendar`). Server-side CalDAV/CardDAV exists as full servers (Stalwart, RustiCal, both AGPL) and as one small permissive-looking handler library (`mailrs-dav`) whose license and maturity need checking.

### Cited Findings
- calcard 0.3.14, 2026-09-15, Apache-2.0 OR MIT: iCalendar/JSCalendar and vCard/JSContact parsing, building and conversion — [crates.io API: calcard](https://crates.io/api/v1/crates/calcard)
- icalendar 0.17.17, 2026-10-26, MIT/Apache-2.0: strongly typed iCalendar builder and parser — [crates.io API: icalendar](https://crates.io/api/v1/crates/icalendar)
- RustiCal: CalDAV/CardDAV server in Rust, AGPL-3.0, built on axum, SQLite storage, supports VEVENT/VTODO/VJOURNAL, OIDC and DAV push; README still labels it WIP; a deployment template pins v0.20.0 — [GitHub: lennart-k/rustical](https://github.com/lennart-k/rustical), [ecosyste.ms listing](https://awesome.ecosyste.ms/projects/github.com%2Flennart-k%2Frustical), [Railway template](https://railway.com/deploy/rustical)
- mailrs-dav 1.0.x-1.1.1: framework-agnostic server-side CalDAV (RFC 4791) and CardDAV (RFC 6352) handlers with bring-your-own storage via `CalendarStore`/`AddressBookStore` traits, with an axum integration example; its README claims to be the only standalone server-side CalDAV/CardDAV library on crates.io — [docs.rs: mailrs-dav](https://docs.rs/crate/mailrs-dav/1.0.3/source/README.md), [docs.rs: mailrs-dav 1.0.2](https://docs.rs/crate/mailrs-dav/1.0.2/source/README.md)
- libdav 0.10.1: CalDAV/CardDAV client library (part of pimsync), useful for interop testing rather than serving — [docs.rs: libdav](https://docs.rs/crate/libdav/0.10.1/source/README.md)
- Stalwart implements JMAP for Calendars at draft-33 as of v1.0.0, i.e. the spec was still an IETF draft in October 2026 — [GitHub: stalwart releases](https://github.com/stalwartlabs/stalwart/releases)

### Inferences
- calcard is the best data-model base because it bridges the DAV formats (iCalendar/vCard) and the JMAP formats (JSCalendar/JSContact) under a permissive license.
- No mature, permissively licensed, reusable CalDAV scheduling (iTIP/iMIP) server library was found; scheduling logic would be written in-house or obtained by adopting an AGPL server.
- JMAP for Calendars still being a draft argues for implementing CalDAV first for client compatibility and treating JMAP calendar endpoints as tracking a moving target.

### Gaps
- mailrs-dav's license, download count, author and test coverage were not verified.
- No standalone vCard-only crate was evaluated (calcard covers vCard).
- RustiCal's latest release number/date was not read from its own releases page.

## 5. Storage

### Takeaway
All candidate embedded stores are maintained: rusqlite 0.44.0, sqlx 0.9.1, redb 5.0.1, fjall 3.1.13, rocksdb 0.25.0, plus tantivy 0.27.0 for search and object_store 0.14.2 for blobs. Comparable Rust servers split two ways: Stalwart offers pluggable backends including RocksDB and SQLite; the Conduit-family Matrix servers use RocksDB; RustiCal uses SQLite.

### Cited Findings
- rusqlite 0.44.0, 2026-12-10, MIT — [crates.io API: rusqlite](https://crates.io/api/v1/crates/rusqlite)
- sqlx 0.9.1, 2026-11-18, MIT OR Apache-2.0 — [crates.io API: sqlx](https://crates.io/api/v1/crates/sqlx)
- redb 5.0.1, 2026-12-02, MIT OR Apache-2.0 (pure-Rust embedded database) — [crates.io API: redb](https://crates.io/api/v1/crates/redb)
- fjall 3.1.13, 2026-10-25, MIT OR Apache-2.0 (log-structured embeddable key-value engine) — [crates.io API: fjall](https://crates.io/api/v1/crates/fjall)
- rocksdb 0.25.0, 2026-08-16, Apache-2.0 (wrapper over the C++ library) — [crates.io API: rocksdb](https://crates.io/api/v1/crates/rocksdb)
- tantivy 0.27.0, 2026-10-17, MIT — [crates.io API: tantivy](https://crates.io/api/v1/crates/tantivy)
- object_store 0.14.2, 2026-09-15, MIT/Apache-2.0: one interface over S3, GCS, Azure Blob and local files — [crates.io API: object_store](https://crates.io/api/v1/crates/object_store)
- Stalwart: pluggable RocksDB, FoundationDB, PostgreSQL, MySQL, SQLite, S3-compatible, Azure, Redis — [Stalwart README v1.0.1](https://raw.githubusercontent.com/stalwartlabs/stalwart/v1.0.1/README.md)
- Tuwunel (Matrix homeserver) uses RocksDB and maintains its own RocksDB fork ("Bump RocksDB to 10.7.5-tuwunel"); all Conduit derivatives share one linear database version, and switching between forks can permanently corrupt the database — [server-rs mirror of tuwunel](https://git.oss.uzinfocom.uz/uchar/server-rs), [GitHub: matrix-construct/tuwunel](https://github.com/matrix-construct/tuwunel)
- RustiCal stores everything in a SQLite database under /var/lib/rustical — [Railway template](https://railway.com/deploy/rustical)
- y-sweet persists Yjs documents to a filesystem or S3-compatible storage — [docs.rs: y-sweet](https://docs.rs/crate/y-sweet/0.5.1)
- Loro stores a 360k-operation history in 361 KB, indicating CRDT documents can be kept as opaque blobs plus incremental updates — [Loro announcement (mirror)](https://github.com/guevara/read-it-later/issues/10701)

### Inferences
- In the spirit of Hula ("easy to administer"), SQLite (metadata, mail index, calendars) + files or object_store (message bodies, attachments, CRDT snapshots) + tantivy (search) gives a single-directory deployment with standard backup tooling; a trait-based store layer as in Stalwart leaves PostgreSQL open for larger sites.
- redb and fjall avoid the C++ build dependency of RocksDB, which matters for Fedora packaging and build times; RocksDB is the proven choice at Matrix-homeserver scale.
- The Conduit-family corruption warning is a cautionary lesson: version and migrate the on-disk schema explicitly from day one. Stalwart's 1.0 requiring an external migration tool is a second example.

### Gaps
- No benchmark comparing redb/fjall/RocksDB/SQLite for this workload was gathered.
- Stalwart's full-text search implementation (in-house vs tantivy) was not verified.
- Fedora packaging status of these crates was not checked (out of scope of fetched sources).

## 6. Federation

### Takeaway
Matrix is the best-supported federated protocol in Rust in late 2026: Tuwunel (Apache-2.0, v1.9.0 Aug 2026), Continuwuity (v26.11.0), and Conduit (v0.10.18, Nov 2026) are all alive, and the ruma (0.18.0) and matrix-sdk (0.20.0) crates are current. conduwuit was archived; Grapevine has no releases. The main Rust ActivityPub framework is AGPL-3.0; XMPP crates are maintained under MPL-2.0.

### Cited Findings
- Wave precedent: SwellRT (a Wave fork) replaced Wave's XMPP federation with Matrix federation in 2016; Apache Wave itself retired from the Apache Incubator on 2018-01-15 — [Wikipedia: SwellRT](https://en.wikipedia.org/wiki/SwellRT), [Apache Incubator: Wave status](https://incubator.apache.org/projects/wave.html)
- conduwuit repository was archived (read-only) on 2026-05-29 per the GitHub banner and points users to Tuwunel — [GitHub: x86pup/conduwuit](https://github.com/x86pup/conduwuit)
- Tuwunel: listed as Stable, Apache-2.0, Rust on matrix.org; v1.9.0 released 2026-08-18; migration from conduwuit is a binary swap; 1.8.0 migrates Conduit databases in place — [matrix.org server list](https://www.matrix.org/ecosystem/servers/), [GitHub: tuwunel releases](https://github.com/matrix-construct/tuwunel/releases), [TWIM 2026-07-03](https://matrix.org/blog/2026/07/03/this-week-in-matrix-2026-07-03/)
- Continuwuity: community continuation of conduwuit; v26.11.0 announced in This Week in Matrix of 2026-12-04; database incompatible with Conduit and Grapevine — [TWIM 2026-12-04](https://matrix.org/blog/2026/12/04/this-week-in-matrix-2026-12-04/), [continuwuity README mirror](https://gitea.com/fosscaports/continuwuity/src/)
- Conduit: still releasing; v0.10.18 on 2026-11-30 (security fix for restricted-room joins), v0.10.17 on 2026-11-14 — [conduit.rs changelog](https://conduit.rs/changelog)
- Grapevine: forked from Conduit 0.7.0; its site says it is "not ready for general use yet" and has no releases — [grapevine.computer.surgery](https://grapevine.computer.surgery/)
- ruma 0.18.0, 2026-11-16, MIT (Matrix protocol types and traits) — [crates.io API: ruma](https://crates.io/api/v1/crates/ruma)
- matrix-sdk 0.20.0, 2026-11-25, Apache-2.0 (high-level client-server library) — [crates.io API: matrix-sdk](https://crates.io/api/v1/crates/matrix-sdk)
- Matrix spec cadence is roughly quarterly; v1.18 landed around March 2026 and v1.19 around July 2026 — [TWIM 2026-03-27](https://matrix.org/blog/2026/03/27/this-week-in-matrix-2026-03-27/), [TWIM 2026-07-03](https://matrix.org/blog/2026/07/03/this-week-in-matrix-2026-07-03/)
- activitypub_federation (Lemmy project): stable 0.6.6, newest pre-release 0.7.0-beta.14 published 2026-10-27, license AGPL-3.0 — [crates.io API: activitypub_federation](https://crates.io/api/v1/crates/activitypub_federation)
- tokio-xmpp 6.0.0, 2026-06-11, MPL-2.0, from the xmpp-rs project on GitLab — [crates.io API: tokio-xmpp](https://crates.io/api/v1/crates/tokio-xmpp)
- CRDT framing from the eg-walker paper: the approach is intended to make peer-to-peer collaboration performance competitive with centralised algorithms — [arXiv abstract](https://arxiv.org/abs/2409.14252)

### Inferences
- Three federation shapes are open: (1) be a Matrix homeserver or application service and carry CRDT updates as custom room events, reusing Matrix identity, room membership and server-to-server auth via ruma; (2) define a small native server-to-server protocol that exchanges CRDT updates directly, since CRDT merge removes the need for Wave's cross-server OT ordering; (3) rely on SMTP as the lowest-common-denominator federation, with waves degrading to email for non-participating domains (which matches the Hula half of the project).
- ActivityPub via activitypub_federation imports AGPL-3.0; XMPP via tokio-xmpp is weak-copyleft MPL-2.0 (file-level), which is compatible with a permissive project.
- The churn in the Conduit family (Conduit to conduwuit to Tuwunel/Continuwuity, archived repos, incompatible databases) is a governance lesson as much as a technical one; depending on `ruma` types is lower risk than embedding a homeserver.

### Gaps
- No existing project carrying Yjs/Loro/Automerge updates over Matrix federation was verified in this research.
- Server-side Rust crates for XMPP (as opposed to client/component libraries) were not identified.
- No permissively licensed Rust ActivityPub server framework was verified.
- Tuwunel releases after v1.9.0 (Aug 2026) were not checked; newer ones likely exist.

## 7. Extensions (Wave robots and gadgets)

### Takeaway
The modern equivalents are all available in Rust and current: wasmtime 51 (WASI 0.3 with native async ratified June 2026) or Extism 1.41 for sandboxed in-process plugins, and the official MCP Rust SDK `rmcp` 3.15 for agent/tool-style robots; webhooks need only the HTTP stack.

### Cited Findings
- wasmtime: latest stable 51.0.1; 52.0.0-rc.1 published 2026-12-05; Apache-2.0 WITH LLVM-exception — [crates.io API: wasmtime](https://crates.io/api/v1/crates/wasmtime)
- WASI 0.3.0 was released 2026-06-11, moving async (`async func`, `stream<T>`, `future<T>`) into the Component Model and removing `wasi:io`; Wasmtime 46 and later run 0.3 components by default — [wasi.dev: WASI 0.3](https://wasi.dev/releases/wasi-p3), [wasi.dev releases](https://wasi.dev/releases), [Bytecode Alliance: WASI 0.3](https://bytecodealliance.org/articles/WASI-0.3)
- Tooling minimums for WASI 0.3: Wasmtime 46+, wit-bindgen 0.46+; `wasmtime serve` runs 0.2 and 0.3 components side by side — [Component Model docs: migrating to P3](https://component-model.bytecodealliance.org/design/migrating-to-p3.html)
- Rust project goal for 2026: bring the `wasm32-wasip3` target to tier 2 — [Rust project goals 2026](https://rust-lang.github.io/goals/2026/wasm-components.html)
- extism 1.41.0, 2026-10-09, BSD-3-Clause ("Extism runtime and Rust SDK") — [crates.io API: extism](https://crates.io/api/v1/crates/extism)
- rmcp 3.15.0, 2026-12-15, Apache-2.0, the Rust SDK in the modelcontextprotocol GitHub organisation — [crates.io API: rmcp](https://crates.io/api/v1/crates/rmcp)
- Apache Wave's own rewrite brief treated robots/APIs and the data model as separable from the server, noting that decoupling the wave data structures from the server "does open up other uses" — [Apache Wave: A Wavy Future brief](https://cwiki-test.apache.org/confluence/x/upe8Aw)
- siphonophore shows a hook-based extension surface on a Rust collaboration server (e.g. hooks before unloading a dirty document, after unload) — [docs.rs: siphonophore](https://docs.rs/crate/siphonophore/0.2.0)

### Inferences
- Wave robots (server-side participants reacting to wave events) map to: a participant identity with an API token + outbound webhooks/event stream for remote bots; WASM components with a WIT-defined interface for in-process, sandboxed bots; and an MCP server endpoint so LLM agents can read and edit waves as tools.
- Wave gadgets (embedded shared-state mini-apps) map to sandboxed iframes or web components whose state is a sub-container in the wave's CRDT document, which all three CRDT engines support via nested map/list types.
- WASI 0.3's native async is a good fit for a tokio host, but it is only six months old; Extism offers a simpler, older plugin ABI under BSD-3-Clause.

### Gaps
- No existing Rust groupware project using WASM plugins for bots was verified.
- rmcp's jump to major version 3 (API stability history) was not examined.
- Matrix application-service/bot APIs as an alternative robot mechanism were not researched in detail.

## 8. Web client

### Takeaway
The richest editor bindings are JavaScript: y-prosemirror / Tiptap's y-tiptap for Yjs (interoperable with a yrs server), loro-prosemirror for Loro, and @automerge/prosemirror for Automerge. A TypeScript client embedded as static assets in the Rust binary is therefore the path with working bindings; Rust/WASM UI frameworks (Leptos 0.8.23, Dioxus 0.7.10, Yew 0.23.0) and htmx 4 are current but have no verified rich-text CRDT editor bindings.

### Cited Findings
- y-prosemirror maps a Y.XmlFragment to ProseMirror state with sync, shared cursors and per-client undo/redo; MIT; about 152k weekly npm downloads; a funded rewrite has been proposed by its author — [GitHub: y-prosemirror](https://www.Github.com/yjs/y-prosemirror), [socket.dev: y-prosemirror](https://socket.dev/npm/package/y-prosemirror/overview/^1.2.12), [Open Collective: y-prosemirror](https://opencollective.com/y-collective/projects/y-prosemirror)
- Tiptap maintains its own fork, `@tiptap/y-tiptap` (v3.0.x, MIT, about 557k weekly downloads) — [socket.dev: @tiptap/y-tiptap](https://socket.dev/npm/package/@tiptap/y-tiptap)
- Yjs documents ProseMirror "versions and showing the differences" as a binding feature — [Yjs docs: ProseMirror](https://beta.yjs.dev/docs/ecosystem/editor-bindings/prosemirror)
- loro-prosemirror: syncs ProseMirror state with Loro, cursor sync via Loro's EphemeralStore, collaborative undo/redo; MIT; 145 stars — [GitHub: loro-dev/loro-prosemirror](https://github.com/loro-dev/loro-prosemirror)
- Loro's JS package `loro-crdt` (WASM) tracks the Rust crate (1.11 to 1.13.x seen on npm CDNs) — [loro-crdt README on jsDelivr](https://cdn.jsdelivr.net/npm/loro-crdt@1.11.0/README.md), [loro-crdt changelog on unpkg](https://unpkg.com/loro-crdt@1.13.9/CHANGELOG.md)
- @automerge/prosemirror 0.2.0: plugin mapping Automerge rich-text documents to ProseMirror via a schema adapter — [@automerge/prosemirror README](https://cdn.jsdelivr.net/npm/@automerge/prosemirror@0.2.0/README.md)
- Yjs-protocol servers in Rust accept stock JS providers: hocuspocus-rs works with `@hocuspocus/provider`; yrs-axum works with the Yjs WebSocket provider — [docs.rs: hocuspocus-rs](https://docs.rs/crate/hocuspocus-rs/0.1.2), [docs.rs: yrs-axum](https://docs.rs/crate/yrs-axum/latest/source/README.md)
- leptos: stable 0.8.23; newest pre-release 0.9.0-rc2 published 2026-12-04; MIT; Leptos 0.8 added axum 0.8 support — [crates.io API: leptos](https://crates.io/api/v1/crates/leptos), [Leptos 0.8.0-alpha notes](https://newreleases.io/project/github/leptos-rs/leptos/release/0.8.0-alpha)
- dioxus: stable 0.7.10; newest pre-release 0.8.0-alpha.4 published 2026-11-27; MIT OR Apache-2.0 — [crates.io API: dioxus](https://crates.io/api/v1/crates/dioxus)
- yew 0.23.0, published 2026-03-10, MIT OR Apache-2.0 — [crates.io API: yew](https://crates.io/api/v1/crates/yew)
- htmx 4.0.0 was released 2026-08-28 (fetch-based rewrite, streaming, built-in morph swaps, explicit attribute inheritance); htmx 2 remains supported indefinitely and stays the npm `latest` until early 2027 — [htmx 4.0.0 announcement](https://four.htmx.org/announcements/2026-08-28-htmx-4.0.0-is-released), [flaviocopes.com: HTMX 4](https://flaviocopes.com/htmx-4/)

### Inferences
- A pragmatic split that keeps "one server binary" as the deliverable: server-rendered HTML (htmx or plain templates) for mail lists, calendar, contacts and admin, in the spirit of Hula's simple web UI; plus a small TypeScript bundle (ProseMirror/Tiptap + the CRDT's JS/WASM package) only for the wave editor; all assets embedded in the binary.
- Choosing Loro means using loro-prosemirror (smaller community, 145 stars) and running the same engine in the browser via WASM; choosing yrs means the browser can use pure-JS Yjs with the much larger y-prosemirror/Tiptap ecosystem. This is the main ecosystem trade-off against Loro's stronger history API.
- A full Leptos/Dioxus/Yew client would require wrapping a JS editor anyway, since no Rust-native rich-text editor with CRDT bindings was found.

### Gaps
- loro-prosemirror's Tiptap compatibility and latest release version were not stated on its repo page; a loro-codemirror package was not verified.
- CodeMirror bindings (y-codemirror.next) were not checked for current versions.
- No source was found demonstrating Leptos/Dioxus/Yew apps using yrs or Loro directly in WASM for rich text.

## 9. Prior art

### Takeaway
No Rust "Wave reborn" project was found. Wave's own lineage ended (Apache Wave retired 2018; SwellRT defunct), and the living prior art is split: Stalwart for all-in-one Rust groupware, the Yjs-server crates for Rust collaboration backends, and the Matrix Rust homeservers for federation.

### Cited Findings
- Apache Wave (Google Wave to FedOne to Wave in a Box) retired from the Incubator on 2018-01-15, with no official Apache release ever made; code lives at github.com/apache/incubator-retired-wave (Java, Apache-2.0) — [Apache Incubator: Wave](https://incubator.apache.org/projects/wave.html), [Apache Wave wiki](https://cwiki.apache.org/confluence/spaces/WAVE/pages/25199463/Home), [Wikipedia: Google Wave](https://EN.wikipedia.com/wiki/Google_Wave)
- A pre-retirement rewrite brief ("A Wavy Future") aimed for a server that serves HTTPS standalone, applies and undoes OT operations, offers search and a federation protocol, with the client data model decoupled from the server — [Apache Wave: A Wavy Future](https://cwiki-test.apache.org/confluence/x/u5e8Aw), [same brief, feature list](https://cwiki-test.apache.org/confluence/x/rZe8Aw)
- Community discussion in 2014 already identified two directions: make the project primarily about the federation protocol with the client as a demonstration, versus product-first; commenters argued open-source projects are better at protocols — [Hacker News thread on Apache Wave](https://news.ycombinator.com/item?id=7532059)
- SwellRT reframed Wave as a backend-as-a-service for real-time apps, moved federation to Matrix in 2016, and transferred its IP to Apache in 2017; Wikipedia describes it in the past tense — [Wikipedia: SwellRT](https://en.wikipedia.org/wiki/SwellRT)
- Gentle's retrospective: Wave was meant to be a general collaborative medium replacing email, federated like email across servers; the OT federation was the part he judged too complex — [josephg.com](https://josephg.com/blog/crdts-are-the-future/)
- Stalwart is the existing Rust all-in-one mail + calendar + contacts + files server, and has deliberately expanded from mail into a "collaboration platform" — [heise: Stalwart 0.12](https://heise.de/-10403990), [stalw.art](https://stalw.art/)
- Rust collaboration backends: y-sweet (Yjs server with persistence and auth, MIT, by Drifting in Space), siphonophore (kameo actors + yrs + axum with hooks) — [GitHub mirror of y-sweet README](https://github.com/knownasilya/voxel), [docs.rs: siphonophore](https://docs.rs/crate/siphonophore/0.2.0)
- Other small Rust mail projects exist around crates.io, e.g. "mailrs", from which mailrs-dav was extracted — [docs.rs: mailrs-dav](https://docs.rs/crate/mailrs-dav/1.0.3/source/README.md)

### Inferences
- Lessons to carry over: (1) Wave's breadth plus a complex federated OT protocol sank adoption and maintenance, so pick a CRDT and keep federation simple; (2) SwellRT's most durable idea was separating the collaborative data service from the conversation UI; (3) Stalwart shows a single Rust binary with pluggable storage and many protocols is achievable, but by a focused team over several years and under AGPL plus enterprise licensing; (4) per-document actor + hooks (siphonophore) is an existing pattern for the collaboration half.
- The combination requested (Wave-style threaded live documents + mail/calendar in one Rust server) appears to be unoccupied territory as of December 2026, based on these searches.

### Gaps
- Searches did not surface a Rust project explicitly positioned as a Wave successor; absence of results is not proof of absence.
- Non-Rust modern Wave-likes and groupware (e.g. Kolab, SOGo, Nextcloud, Bongo's own afterlife) were outside what was fetched here.
- The original "A Wavy Future" proposal document (Google Doc) was not opened.

## 10. Process architecture (translating Hula's agent model)

### Takeaway
The Rust servers examined ship as a single binary on tokio and scale out via external coordination rather than many local daemons; actor crates (ractor 0.16.6, kameo 0.22.2) are maintained and one Rust collaboration server already uses kameo for per-document actors.

### Cited Findings
- ractor 0.16.6, 2026-11-06, MIT ("actor framework for Rust") — [crates.io API: ractor](https://crates.io/api/v1/crates/ractor)
- kameo 0.22.2, 2026-07-18, MIT OR Apache-2.0 ("Fault-tolerant Async Actors Built on Tokio") — [crates.io API: kameo](https://crates.io/api/v1/crates/kameo)
- siphonophore builds a Yjs sync server on kameo actors and composes with an existing axum router — [docs.rs: siphonophore](https://docs.rs/crate/siphonophore/0.2.0)
- Stalwart is an all-in-one server ("ready in minutes") covering SMTP, JMAP, IMAP, POP3, ManageSieve, DAV, spam filtering and web admin in one product; for multi-node operation it uses Zenoh or Kafka/Redpanda/NATS/Redis for coordination — [Stalwart slides](https://stalw.art/slides), [heise: Stalwart 0.12](https://heise.de/-10403990)
- Stalwart added `sd_notify` support in v0.16.26 (Oct 2026), i.e. systemd readiness notification for a single service unit — [GitHub: stalwart releases](https://github.com/stalwartlabs/stalwart/releases)
- Tuwunel is likewise deployed as one executable (migration is described as changing the path to the executable) — [GitHub: matrix-construct/tuwunel](https://github.com/matrix-construct/tuwunel)
- tokio 1.54.x is the runtime underneath all of the above — [crates.io API: tokio](https://crates.io/api/v1/crates/tokio)
- Extension isolation is available in-process via WASM sandboxing (wasmtime 51, WASI 0.3) rather than OS processes — [crates.io API: wasmtime](https://crates.io/api/v1/crates/wasmtime), [wasi.dev releases](https://wasi.dev/releases)

### Inferences
- Hula's agents (SMTP agent, IMAP agent, queue, store, calendar, web) translate naturally to tokio tasks or actors inside one binary, each owning a listener and communicating over typed channels to a shared store service; this preserves the modular mental model while giving one systemd unit, one config file and one data directory on Fedora.
- Per-wave (per-document) actors are a natural fit: one task owns the CRDT document, applies updates serially, fans out to WebSocket subscribers, and persists; this is the pattern siphonophore uses.
- An actor framework buys supervision/restart and a uniform message API; plain tokio tasks plus mpsc/broadcast channels have fewer dependencies. Either can later be split into multiple systemd units (e.g. a separately sandboxed SMTP receiver using systemd hardening and socket activation) if the internal interfaces are message-based from the start.
- Multiple cooperating processes would require an IPC protocol (e.g. tonic gRPC) and a versioned internal API, recreating the operational complexity Hula tried to hide; the evidence from Stalwart and Tuwunel is that single-binary is the prevailing Rust choice.

### Gaps
- No source directly comparing ractor and kameo in production was gathered.
- Hula/Bongo's original agent list and IPC mechanism are covered by other researchers and were not re-verified here.
- Fedora-specific packaging and systemd hardening guidance for Rust services was not researched.
