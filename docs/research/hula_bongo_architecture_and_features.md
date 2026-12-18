# Novell Hula (2005-2006) and the Bongo Project (2007-2010): architecture, features, interface and administration

Research date: December 2026. Scope labels used throughout: **[Hula]** = Novell-led project 2005-2006; **[Bongo]** = community fork 2007-2010 (C and Python); **[Bongo-Go]** = the 2026 Go reimplementation that now occupies the bongo-project GitHub repository and website (not the code the user is asking about, but it changes where the sources are). **Planned** vs **shipped** is marked per item.

Source access notes (important for the report writer):
- web.archive.org was blocked in this environment ("Access to this website has been blocked"). No hula-project.org wiki page (1.0 Architecture Overview, Rich Web Client, Calendar Ideas, Search Agent) could be read. Everything about Hula internals below comes from secondary sources and from the Bongo wiki, which inherited Hula's design.
- The original Bongo wiki is preserved at https://bongo-project.org/history/ and was readable, but many pages are thin stubs (the wiki itself was incomplete in 2007-2010). The fetch tool returns a summarised reading of each page, not raw text, so command lists and tables below are as summarised, not verbatim.
- github.com/bongo-project/bongo no longer shows the legacy C tree on its default branch (see the code section). The src/agents, src/libs, src/www layout named in the brief could NOT be verified.
- github.com/bongo-project (organisation page) hit a fetch-service rate limit twice and was not read.
- The Register article of 29 Nov 2006 redirected to a paywall host and was not read beyond the search snippet.
- Alex Hudson's blog posts all display the date 22 September 2008, which looks like a blog-migration timestamp, not the true writing date (for example "Aftermath of 0.3" carries that date although 0.3 came out around the end of January 2008). Treat Hudson post dates as "2007-2009, exact date unknown".

---

## 1. What was the server architecture? (agent model, manager, protocols between agents, configuration)

### Takeaway
Hula and Bongo split what a monolithic Unix MTA does into small single-purpose daemons called agents (store, queue, SMTP, IMAP, POP3, antispam, antivirus, rules, calendar command, web), all started by one init-like manager process, all talking line-based text protocols over TCP to two hubs: the store agent (NMAP, TCP 689) and the queue agent (TCP 8670). Agents "register" with the queue for a numbered queue stage and see every message as it passes, which is the extension mechanism. In Hula, configuration lived in an LDAP-like directory layer called MDB; Bongo moved configuration into JSON documents inside the store.

### Cited Findings
**Agent concept [Bongo wiki, inherited from Hula/NetMail]**
- An agent is a standalone program, like a Unix daemon but more specialised and lightweight; Bongo splits the job of a Unix MTA into separate agents (the page's example: SMTP, the mail queue, delivery). Named agents include SMTP, IMAP, POP3, antivirus, queue and Store. The reference for writing a new agent is a 'generic' skeleton agent at `src/agents/generic`. — [Bongo wiki: Development/Agent](https://bongo-project.org/history/Development/Agent.html)
- Component groups listed on the architecture page: core libraries (msgapi and others), core binaries and utilities (bongo-manager, bongo-config and others), agents (bongosmtp, bongoimap and others), the admin interface Hawkeye, and Dragonfly. The page refers to a diagram that is not preserved as text. — [Bongo wiki: Development/Architecture](https://bongo-project.org/history/Development/Architecture.html)

**Manager process**
- [Bongo] `bongo-manager` launches the agents the administrator specifies; the wiki compares it to init: it starts all the daemons before the system is usable. — [Bongo wiki: BongoManager](https://bongo-project.org/history/AdministrationGuide/BongoManager.html)
- [Hula] The equivalent was `hulamanager`. A February 2006 console log shows the start-up order: "Loading Hula agents for server Hula Messaging Server", then `huladmc`, `hulanmap`, `hulasmtp`, `hulawebadmin`, `hulaqueue`... (the log is cut off after that; hulawebadmin failed there because port 89 was in use). — [Arch Linux forum thread, 20-21 Feb 2006](https://bbs.archlinux.org/viewtopic.php?id=18971)
- [Hula] Stop was `hulamanager -s` (a 2005-2006 how-to also says shutdown could take several minutes); source builds had no init script, packages did. — [element14 blog, Hula on Ubuntu 5.10](https://element14.wordpress.com/category/hula/)
- [Bongo] Originally the manager had a hard-coded C table of agent specs (name, agent type constant, a numeric priority, a flag), e.g. `bongodmc`, `bongostore` (priority 2), `bongopop3` (3), `bongocalcmd` (3); adding an agent meant recompiling the manager. Hudson replaced this with a JSON document in the store listing agents with name, priority and enabled flag (example agents: bongoqueue, bongosmtp, bongopop3, bongocalcmd), so agents can be added or disabled by editing a store document. — [Alex Hudson, "Reading configuration from store"](https://www.alexhudson.com/2008/09/22/reading-configuration-from-store)
- [Bongo] In the same change Hudson deleted the DMC code (about 3,000 lines that only produced a few statistics). DMC had been the management/statistics channel (bongodmc, port 21289). — [Alex Hudson, same post](https://www.alexhudson.com/2008/09/22/reading-configuration-from-store); [Bongo wiki: PortAssignments](https://bongo-project.org/history/AdministrationGuide/PortAssignments.html)

**Ports and agent binaries [Bongo wiki; Hula used the same scheme with a `hula` prefix]**
- bongostore: NMAP on TCP 689 (configurable). bongoqueue: TCP 8670 (configurable). bongosmtp: 25 and 465. bongoimap: 143 and 993. bongopop3: 110 and 995. bongodmc (statistics interface): 21289, fixed. bongoconnmgr (Connection Manager): UDP 689, fixed. — [Bongo wiki: PortAssignments](https://bongo-project.org/history/AdministrationGuide/PortAssignments.html)

**NMAP and the queue**
- NMAP is described in the Bongo admin guide as the "Networked Messaging Application Protocol", an RFC-style text protocol used to reach user mailboxes and message queues; third-party functions such as fax, voice mail and list servers were meant to be integrated by writing NMAP-speaking applications. (The brief's expansion "Novell Messaging Application Protocol" is not what this source says.) — [Bongo wiki: ProtocolDescriptions (search-result text)](http://bongo-project.org/Documentation/AdministrationGuide/ProtocolDescriptions.html)
- The Bongo Queue is a set of numbered mail spools through which mail passes before reaching the store; the Queue Agent runs it and other agents register with it to see mail as it passes. — [Bongo wiki: QueueProtocol](https://bongo-project.org/history/Development/QueueProtocol.html)
- Queue session commands: AUTH (system credential, grants manager-level access; replies 1000 OK or 3242 bad authentication), PASS SYS, PASS USER (binds a user identity to the session; 1000 / 3010 invalid arguments / 3242), QUIT, QWAIT, QFLUSH. Queue commands (names only, the wiki never documented syntax): QADM, QADDQ, QABRT, QBODY, QBRAW, QCOPY, QCREA, QDELE, QDSPC, QGREP, QHEAD, QINFO, QMOD (FROM, FLAGS, LOCAL, MAILBOX, RAW, TO), QMIME, QMOVE, QRCP, QRETR, QRTS, QRUN, QSRCH (DOMAIN, HEADER, BODY, BRAW), QSTOR (ADDRESS, CAL, FLAGS, FROM, LOCAL, MESSAGE, RAW, TO). — [Bongo wiki: QueueProtocol](https://bongo-project.org/history/Development/QueueProtocol.html)
- Reply codes are four-digit numerics in the style 1000 = OK, 3xxx = error. — [Bongo wiki: QueueProtocol](https://bongo-project.org/history/Development/QueueProtocol.html)
- [Bongo] The SMTP agent was later split: a new outbound agent provisionally named `bongosmtp_o` ("agent that delivers smtp mail to remote systems"); Hudson suggested `bongosmtpc` (client) following the spamd/spamc pattern. — [Alex Hudson, "Suggestion for Pat"](https://www.alexhudson.com/2008/09/22/suggestion-for-pat)

**Configuration and directory**
- [Hula/early Bongo] Configuration and users were held in "MDB", described in the 0.3 release notes as an LDAP-like system that was being removed; configuration loading was simplified in 0.3. — [Bongo 0.3.0 release notes](https://bongo-project.org/history/ReleaseNotes/0.3.0.html)
- [Bongo, plan for 1.0] Manager tells each agent which store to connect to and how to authenticate; agents then pull their configuration from the store; on the manager's instruction they reload config and/or write statistics into the store. Config and preferences become JSON documents in the store, protected by store ACLs; user authentication moves to a simpler auth API; LDAP could be dropped. A more verbose manager-to-agent messaging protocol replaces the RPC parts of the old management protocol; a lead manager relays to managers on other servers. Only one store supported for 1.0 ("one store is enough for anyone"). — [Alex Hudson, "Bongo architecture"](https://www.alexhudson.com/2008/09/22/bongo-architecture/)
- NetMail heritage: NetMail allowed clustering with no single point of failure (replicated configuration directory, replicated store, redundant agents across servers). Bongo was designed for this (e.g. IMAP on a different host from the store) but hard-codings made it practically impossible at the time. — [Alex Hudson, "Bongo architecture"](https://www.alexhudson.com/2008/09/22/bongo-architecture/); [Alex Hudson blog index p.20](https://www.alexhudson.com/blog/page/20/)
- Hudson cites the Rules agent as the cleaner model of agent control/statistics compared with the older SMTP agent code. — [Alex Hudson, "Bongo architecture"](https://www.alexhudson.com/2008/09/22/bongo-architecture/)

**Antispam / antivirus**
- [Bongo] Roadmap M1 (target late Feb 2007): antispam and antivirus integration with command-line configuration, plus a logging review. Hudson expected the antispam and antivirus agents to be the first re-enabled after the config-in-store change. — [Bongo wiki: RoadMap](https://bongo-project.org/history/RoadMap.html); [Alex Hudson, "Reading configuration from store"](https://www.alexhudson.com/2008/09/22/reading-configuration-from-store)

### Inferences
- The design reduces to two hubs plus spokes: a document store with a text protocol, and a staged queue with a text protocol. Every other feature (SMTP in, SMTP out, IMAP, POP, spam, virus, rules, calendar-by-mail, web) is a client of one or both. For a Rust rebuild this maps naturally onto tasks or processes sharing two internal APIs.
- Queue-stage registration (agents subscribe to a numbered stage and are handed each message) is the plug-in model; the numeric "priority" in the manager table is most likely start order (store first at 2, protocol agents later), but no source states this.
- The antispam/antivirus agents were queue-registered agents that handed mail to external scanners (SpamAssassin's spamd and ClamAV are the usual targets and Hudson's spamd/spamc analogy points that way), but no page read here names the scanners explicitly.
- The move from an LDAP-like directory to JSON-documents-in-the-store was the biggest simplification Bongo made to Hula's framework: one data plane for mail, calendar, contacts, config and stats, one ACL model.

### Gaps
- Meaning of each queue number (e.g. incoming, spam-check, virus-check, rules, deliver, outgoing) and the QWAIT callback handshake: the wiki page lists the command names only. Legacy source needed.
- No documentation found for the rules agent's rule format, the calendar agent (`bongocalcmd`), the Connection Manager's exact function, or the list of all Hula agent binaries.
- Hula's own "1.0 Architecture Overview" wiki pages could not be read (archive.org blocked).

---

## 2. How did the store work on disk, and how did it change from Hula to Bongo?

### Takeaway
The store is one document repository for the whole system, modelled on a filesystem: per-user "stores" at the root, collections (folders) and typed documents (mail, events, contacts, later config) inside, with fine-grained ACLs for sharing. Hula planned and partly built this unified store with full-text search (CLucene); Bongo made that "store branch" its trunk, then rewrote the store again for 0.4 and dropped the CLucene index in the rewrite.

### Cited Findings
- [Bongo] The store is "basically the document repository for the entire system": it plays the part of the Unix mail spool and also holds calendar items and contacts. It "implements a fine-grained access control system" for security and sharing. It is "closely modelled on a traditional filesytem, but with slight specialisations". At the root are "stores", each normally one user and named after that user. — [Bongo wiki: Development/StoreAgent](https://bongo-project.org/history/Development/StoreAgent.html)
- [Bongo] Disk layout (admin guide, written against the autotools build; `$prefix` default /usr/local): mailboxes at `$prefix/var/bongo/users/<username>`; message queue at `$prefix/var/bongo/spool`; "SCMS data" at `$prefix/var/bongo/scms`; certificates at `$prefix/var/bongo/dbf`; web templates at `$prefix/lib/modweb`; log at `$prefix/var/log/messages`; binaries in `$prefix/bin` and `$prefix/sbin`. — [Bongo wiki: DirectoryStructure](https://bongo-project.org/history/AdministrationGuide/DirectoryStructure.html)
- [Hula, planned] Wikipedia's summary of the Hula wiki: the mail store was to be redeveloped to add search and calendaring (CalDAV), and a search facility over all mail and calendar data in the server was one of three main directions. — [Wikipedia: Hula (software)](https://en.wikipedia.org/wiki/Hula_(software))
- [Bongo] The fork concentrated on Hula's "Store branch", which became Bongo's trunk. — [ploum journal on linuxfr, 16 Feb 2007 (search-result text)](https://linuxfr.org/users/ploum/journaux/projet-bongo-fork-de-hula-news-refus%C3%A9e)
- [Bongo] After Novell's control ended the community found "skeletons in the closet"; the backend and mail storage were completely rewritten. — [linuxfr news by ploum, 1 Feb 2008 (search-result text)](https://linuxfr.org/news/bongo-m3-un-nouveau-serveur-courrielcalendrier.epub)
- [Bongo 0.3] CLucene was the search subsystem and could crash on 64-bit platforms (marked fixed); installing into /usr could clash with a system CLucene, i.e. Bongo bundled its own copy. — [Bongo 0.3.0 release notes](https://bongo-project.org/history/ReleaseNotes/0.3.0.html)
- [Bongo 0.4] The store was fully reworked; mostly invisible to users, but IMAP users should see better speed and reliability. Upgrade path is mailbox backup and restore. — [Bongo 0.4.0 release notes](https://bongo-project.org/history/ReleaseNotes/0.4.0.html)
- [Bongo, experimental store that became 0.4] The CLucene index was removed and the query interface to it no longer exists; some store protocol commands had an undocumented "query" parameter, which prompted a query-parsing redesign. — [Alex Hudson blog index p.19, "Parsing queries"](https://www.alexhudson.com/blog/page/19/)
- [Bongo] A "Bongo Query Language" page exists in the wiki index (not fetched). — [Bongo wiki index](https://bongo-project.org/history/)
- [Bongo] Tools: `bongo-storetool` with store-backup and store-restore options; `bongo-queuetool flush` to unjam the queue. — [Bongo 0.6.0 release notes](https://bongo-project.org/history/ReleaseNotes/0.6.0.html)
- [Bongo] Conversations are computed by the store/web layer from subject: a long-standing known issue is that emails with no subject get grouped into one conversation. — [Bongo 0.1.0 release notes](https://bongo-project.org/history/ReleaseNotes/0.1.0.html); [Bongo 0.4.0 release notes](https://bongo-project.org/history/ReleaseNotes/0.4.0.html)
- [Bongo] Hudson reported running the new store on the project's own server and that mail filters no longer fail from server-side re-processing; the store still lacked a few functions the web UI needed, hence server-only releases. — [Alex Hudson, "Notes on the end of Bongo hackweek"](https://www.alexhudson.com/2008/09/22/notes-on-the-end-of-bongo-hackweek/)
- [Bongo-Go, 2026, for contrast only] The Go rewrite keeps the same idea in modern form: content-addressed blobs for bodies, per-user SQLite plus Bleve indexes that are derived and rebuildable. — [GitHub README](https://github.com/bongo-project/bongo/blob/main/README.md)

### Inferences
- The durable design idea is "one store, typed documents, one ACL system, derived indexes": mail, events, contacts and eventually configuration are all documents in per-user stores, and IMAP folders, calendars and address books are just collections.
- Bongo's removal of CLucene suggests the C++ full-text dependency cost more (64-bit crashes, packaging clashes) than it returned; search moved to the store's own query language. A rebuild should treat full-text as a rebuildable side index, never as source of truth.

### Gaps
- SQLite use: the brief states the store used SQLite indexes per user. No page read here confirms it; the store page is a stub. Legacy source or the archived "Store Overview" wiki page is needed. I could not confirm document type numbers, flags, properties, or the store command set (commands such as collection listing, read, write, property get/set, watch/events are remembered from the Hula design but are unsourced here).
- "SCMS" is not expanded in the page read; in NetMail it was the single-copy message store, but that is from memory, not a fetched source.
- The Hula-era on-disk format before the store branch (NetMail-style mailbox files) was not documented in anything fetched.

---

## 3. What did the web interface look like and do? (Dragonfly)

### Takeaway
Dragonfly was a single-page AJAX client that put mail, calendar and contacts in one tabbed window with a summary page, Gmail-style conversations, cross-type search, drag-and-drop calendar editing, natural-language "Quick Event" entry and iCalendar publish/subscribe. It was the reason people noticed Hula, but in Bongo it proved fragile enough that 0.4 to 0.6 shipped without a usable web UI.

### Cited Findings
**What it did [Bongo admin guide describing the UI inherited from Hula]**
- Web interface to mail, events and contacts in a modern browser; changes save in the background with no page reloads. — [Bongo wiki: DragonflyInfo](https://bongo-project.org/history/AdministrationGuide/DragonflyInfo.html)
- Integrated mail and calendar: a summary tab shows new mail and upcoming events; invitations move between mail and calendar; one search covers mail, events and contacts. — [same](https://bongo-project.org/history/AdministrationGuide/DragonflyInfo.html)
- Conversations: related messages grouped under one heading in inbox and search results. — [same](https://bongo-project.org/history/AdministrationGuide/DragonflyInfo.html)
- Calendar: daily, upcoming, weekly and monthly views; events created and edited directly on the grid, including drag and drop; "Quick Event" parses a plain sentence, the documented example being "Dinner with Jessica tomorrow at 6"; built on iCalendar so calendars can be subscribed to and published. — [same](https://bongo-project.org/history/AdministrationGuide/DragonflyInfo.html)
- Browser targets: Firefox 1.5+, Safari 2.0+, Internet Explorer 6.0+. — [same](https://bongo-project.org/history/AdministrationGuide/DragonflyInfo.html)
- The summary page includes a "week ahead" view; there is a "This is me" contact label and a "Send feedback" link that still pointed at Novell. — [Bongo wiki: Dragonfly Bongo 1.0](https://bongo-project.org/history/Development/Dragonfly.html)

**History of the UI [Hula]**
- Launch-time plan (Feb 2005): a web client "in the style of Google's Gmail". — [InfoWorld, Neil McAllister, 25 Feb 2005](https://www.infoworld.com/article/2212464/can-novell-sponsored-hula-take-down-exchange.html)
- August 2005: Flash screencasts of an AJAX Hula calendar circulated; TechCrunch compared it to Apple iCal. — [TechCrunch, 23 Aug 2005](https://techcrunch.com/2005/08/23/hula-possibly-a-new-ajax-calendar/)
- By September 2006 the UI had been "radically changed" from the earlier 'Aurora' UI to the new 'Dragonfly' JavaScript rich UI, available from Novell SVN. — [Linux Today summary of linuxedge.org "First Look: Hula Mail & Calendar Server SVN", 5 Sep 2006](https://www.linuxtoday.com/infrastructure/linux-edge-first-look-hula-mail-calendar-server-svn/)
- Hula's classic webmail ran on port 8080 by default next to web admin on port 89. — [Ubuntu Forums how-to](https://ubuntuforums.org/showthread.php?t=689657)
- Teichman (Nov 2006) called the web interface the most interesting part of Hula. — [InfoWorld, 29 Nov 2006](https://www.infoworld.com/article/2195355/novell-pulls-plug-on-hula-collaboration-server-project-2.html)
- Ploum (Jan 2008): Dragonfly was "ultra polished" in screencasts, but the real software was stuck between the old interface and Dragonfly; later in Bongo, Dragonfly "sucks" and a replacement was being worked on. — [ploum.net, 30 Jan 2008](https://ploum.net/182-somewhere-in-the-21st-century-a-little-bongo-history/index.html)

**What was missing [Bongo, the 1.0 to-do list, i.e. NOT shipped]**
- Localisation via gettext (English only); meaningful error messages (most failures surfaced as a failed login); time-zone bugs; user preferences for time zone, name/address, password; composer line wrapping, quoting, contact lookup with multi-select, multiple From addresses; "reply to list"; auto-adding contacts from From/CC and contact groups; search covering calendar items; sharing of calendars and inboxes for departments or meeting rooms. — [Bongo wiki: Dragonfly Bongo 1.0](https://bongo-project.org/history/Development/Dragonfly.html)
- 0.3: web interfaces had to run on their own domain and their URLs were not configurable; web admin under Apache was broken then fixed. 0.4: web UI "seriously faulty", not usable. 0.6: web UI not included. M5 plan: a new web UI for mail and calendar. — [0.3.0 notes](https://bongo-project.org/history/ReleaseNotes/0.3.0.html); [0.4.0 notes](https://bongo-project.org/history/ReleaseNotes/0.4.0.html); [0.6.0 notes](https://bongo-project.org/history/ReleaseNotes/0.6.0.html)
- A security issue existed between Dragonfly and Hawkeye that the config-in-store redesign was meant to solve. — [Alex Hudson, "Bongo architecture"](https://www.alexhudson.com/2008/09/22/bongo-architecture/)

**Implementation**
- The original Bongo was written in C and Python. — [bongo-project.org/history](https://bongo-project.org/history/)
- Web templates for the older "Modular Web agent" lived in `$prefix/lib/modweb`; the standards table attributes some standards to the "Modular Web agent". — [DirectoryStructure](https://bongo-project.org/history/AdministrationGuide/DirectoryStructure.html); [SupportedStandards](https://bongo-project.org/history/AdministrationGuide/SupportedStandards.html)
- The web UI and web admin were served through Apache in Bongo 0.3 (an "Apache" development page exists in the wiki index). — [0.3.0 notes](https://bongo-project.org/history/ReleaseNotes/0.3.0.html); [wiki index](https://bongo-project.org/history/)

### Inferences
- Dragonfly's architecture as commonly described (a JavaScript client exchanging JSON with a Python layer that speaks the store protocol) is consistent with "C and Python", with JSON documents in the store, and with Apache hosting, but none of the pages read states the JSON/Python wiring explicitly. Treat it as probable, not confirmed.
- The ease-of-use lessons that can be sourced: one window for mail + calendar + contacts; a landing summary (new mail + week ahead); conversations as the default mail unit; search over folders; direct manipulation on the calendar; a one-line natural-language event box; calendars shared as plain iCalendar URLs. Starring and "search-centric navigation" named in the brief were not confirmed by any page read.
- The failure lessons: a UI that reports every backend error as "login failed", fixed URLs/own-domain requirement, and a web tier whose needs (query functions) lagged the store rewrite. A rebuild should make the web API a first-class store client with typed errors.

### Gaps
- Hula wiki "Rich Web Client" and "Calendar Ideas" pages (archive.org) not readable, so the original design rationale, URL scheme and JSON formats are missing.
- No screenshots were examined. Starring, keyboard shortcuts, contact UI details and the composer are not described in fetched sources.
- "Calendar Sharing Story Board" wiki page exists but was not fetched.

---

## 4. Which standards and protocols were supported or planned?

### Takeaway
Shipped: SMTP with common extensions, IMAP4rev1 with ACL, POP3, MIME, TLS, iCalendar and iMIP, an LDAP-style directory, even SNMP from NetMail. Planned but never completed in the C code base: CalDAV. No evidence found of CardDAV, Sieve or SyncML in Hula or original Bongo.

### Cited Findings
- [Hula, announced Feb 2005] Built on SMTP, IMAP, iCalendar and the "emerging" CalDAV; email, calendaring and address book. — [Novell press release, 15 Feb 2005](https://wwwstage.microfocus.com/about/press-room/article/2005/pr05014/); [eWeek, 15 Feb 2005](https://www.eweek.com/servers/novell-unveils-hula-open-source-collaboration-project/)
- [Hula] CalDAV was then an IETF draft; Outlook client support was named as a next step. — [InfoWorld, 25 Feb 2005](https://www.infoworld.com/article/2212464/can-novell-sponsored-hula-take-down-exchange.html)
- [Bongo standards table, 32 entries, largely inherited NetMail documentation] SMTP: RFC 2821, 1426 (8BITMIME), 1869 (ESMTP), 1870 (SIZE), 1891 (DSN), 1985 (ETRN), 2197 (pipelining). POP3/IMAP: RFC 1939, 2449 (POP3 extensions), 3501 (IMAP4rev1), 2086 (IMAP ACL), 2195 (CRAM-MD5). Formats: RFC 1123, 2045-2047, 2231, 2279 (UTF-8), 2822, plus CJK/Vietnamese charset RFCs 1922, 1468, 1456. Security: RFC 2246 (TLS 1.0), 2311 (S/MIME), 2459 (X.509), PKCS 1-12. Calendar: RFC 2445 (iCalendar), 2447 (iMIP). Directory/management: RFC 1777 (LDAP), RFC 1157/1213/1215 (SNMP). Each row names the agent it applies to (SMTP, POP, IMAP, Modular Web agent). — [Bongo wiki: SupportedStandards](https://bongo-project.org/history/AdministrationGuide/SupportedStandards.html)
- [Bongo] Client compatibility claim in the admin guide: any POP3/IMAP4 client (Evolution, Thunderbird, GroupWise, Outlook Express, Eudora, Pegasus...). — [Bongo wiki: ProtocolDescriptions (search-result text)](http://bongo-project.org/Documentation/AdministrationGuide/ProtocolDescriptions.html)
- [Bongo 0.1] IMAP and POP3 supported encrypted connections; SMTP did not yet. [0.6] outbound SMTP over TLS had known problems. — [0.1.0 notes](https://bongo-project.org/history/ReleaseNotes/0.1.0.html); [0.6.0 notes](https://bongo-project.org/history/ReleaseNotes/0.6.0.html)
- [Bongo, planned] CalDAV started at M3, completed at M4 on the roadmap; the calendar-server spec says "CalDAV, or possibly WCAL?", targets Sunbird, Lightning and maybe Evolution, must show the same data Dragonfly shows; implementation options "hadn't been explored yet". — [RoadMap](https://bongo-project.org/history/RoadMap.html); [Development/CalendarServer](https://bongo-project.org/history/Development/CalendarServer.html)
- [Hula] Evolution 2.6 shipped with Hula support. — [Wikipedia: Hula (software)](https://en.wikipedia.org/wiki/Hula_(software))
- [Bongo] Virtual domains, alias/forward agent, mail forwarding and address rewriting were planned for M2/M4. — [RoadMap](https://bongo-project.org/history/RoadMap.html); [0.3.0 notes](https://bongo-project.org/history/ReleaseNotes/0.3.0.html)
- [Hula] Virtual domains were configured in web admin under the SMTP agent's global settings; SMTP required authentication for submission by default. — [Ubuntu Forums how-to](https://ubuntuforums.org/showthread.php?t=689657)

### Inferences
- Calendar access for third-party clients in practice was iCalendar-over-HTTP publish/subscribe plus iMIP invitations by mail; true CalDAV never reached users in Hula or original Bongo (it remained a roadmap item through 0.6). The Register's 2006 summary that Hula "featured ... support for CalDAV" overstates what shipped.
- A Fedora-era Rust rebuild should treat CalDAV, CardDAV, Sieve/ManageSieve, JMAP and modern auth as new work, not as heritage to port.

### Gaps
- CardDAV, WebDAV file access, Sieve, SyncML: no mention found in any source read. The rules agent's filter language is undocumented in what was fetched.
- Internal user database vs LDAP in final Bongo: the direction (drop MDB/LDAP, auth API, config in store) is sourced; the finished state is not.

---

## 5. What was announced at launch, what was on the roadmap, what shipped, and release versions/dates

### Takeaway
Hula was announced by Jack Messman at LinuxWorld Boston on 15 February 2005 with 200,000+ lines of NetMail code; it never reached a 1.0 (Teichman said in November 2006 it was a few months from a first release). Bongo shipped numbered milestones 0.1 (M1) through 0.6 between 2007 and about 2009, all alpha, source-first, and from 0.4 onward server-only.

### Cited Findings
**Launch [Hula]**
- Announced 15 Feb 2005 in CEO Jack Messman's LinuxWorld Boston keynote; Messman hoped Hula would become for collaboration what Apache is for web serving. — [eWeek, 15 Feb 2005](https://www.eweek.com/servers/novell-unveils-hula-open-source-collaboration-project/)
- Donation: more than 200,000 lines of NetMail source; NetMail installed base over 4 million users; scalability claim of 250,000 registered users on a single PC with 50,000 simultaneously connected. — [Novell press release](https://wwwstage.microfocus.com/about/press-room/article/2005/pr05014/). Later how-tos repeat the figure as 200,000 registered / 50,000 simultaneous. — [element14 blog](https://element14.wordpress.com/category/hula/)
- University of Louisville ran 32,000 student mail and calendar accounts on one NetMail server. — [Novell press release](https://wwwstage.microfocus.com/about/press-room/article/2005/pr05014/)
- About 25 Novell employees assigned; a commercial Hula server offering was expected later in 2005; future NetMail releases were to derive from Hula. — [InfoWorld, Feb 2005](https://www.infoworld.com/article/2210634/novell-details-open-source-project-wares.html); [Route Fifty/GCN, Feb 2005](https://www.route-fifty.com/digital-government/2005/02/with-hula-project-novell-will-dance-to-open-source-tune/305340/); [InfoWorld, 25 Feb 2005](https://www.infoworld.com/article/2212464/can-novell-sponsored-hula-take-down-exchange.html)
- Endorsers/partners: Mozilla Foundation, OSAF (Chandler), OSDL, Tim O'Reilly, Netline (Open-Xchange), Messaging Architects, GWAVA. — [Novell press release](https://wwwstage.microfocus.com/about/press-room/article/2005/pr05014/)
- Messman: the project focuses on the server side, not the client side. A Novell developer on Slashdot: the calendar could be run separately from the mailer/MTA ("one-problem one-tool"). — [Route Fifty/GCN](https://www.route-fifty.com/digital-government/2005/02/with-hula-project-novell-will-dance-to-open-source-tune/305340/); [Slashdot thread, 15 Feb 2005](https://linux.slashdot.org/story/05/02/15/2228204/novell-releasing-hula-and-200000-lines-of-code)
- Three expansion directions: calendaring (CalDAV), rich web client, server-wide search. — [Wikipedia: Hula (software)](https://en.wikipedia.org/wiki/Hula_(software))
- April 2006: reports that Novell would fold iFolder and Hula into a product called "Maui"; commentary noted Hula had gone quiet. — [OSNews](https://www.osnews.com/story/14078/novell-to-combine-ifolder-hula-into-maui/)
- No Hula 1.0: on 28 Nov 2006 Teichman said Hula was likely a few months from a first release. — [InfoWorld, 29 Nov 2006](https://www.infoworld.com/article/2195355/novell-pulls-plug-on-hula-collaboration-server-project-2.html)

**Bongo roadmap and releases**
- Roadmap: M1 (target late Feb 2007) antispam/antivirus + logging; M2 web user admin, CLI review, virtual domains, alias/forward agent; M3 CalDAV start + i18n, technical preview; M4 web admin and CalDAV complete; M5 feature complete/beta; M6 security review then 1.0. — [RoadMap](https://bongo-project.org/history/RoadMap.html)
- 0.1.0 (M1): first release, source only, working mail and calendar with web UI and basic CLI tools, alpha. Date not on the page. — [0.1.0 notes](https://bongo-project.org/history/ReleaseNotes/0.1.0.html)
- 0.2.0 (M2): planned March 2007, slipped to May 2007. — [ploum.net, 30 Jan 2008](https://ploum.net/182-somewhere-in-the-21st-century-a-little-bongo-history/index.html)
- 0.3.0 (M3): available for testing by 30 Jan 2008 (planned April 2007); 0.3.1 expected the following weekend. Working mail and calendar, web UI for both, web admin, CLI tools; MDB removal under way. Five months had passed since the previous proper release. — [ploum.net](https://ploum.net/182-somewhere-in-the-21st-century-a-little-bongo-history/index.html); [linuxfr, 1 Feb 2008](https://linuxfr.org/news/bongo-m3-un-nouveau-serveur-courrielcalendrier.epub); [0.3.0 notes](https://bongo-project.org/history/ReleaseNotes/0.3.0.html); [Alex Hudson blog index](https://www.alexhudson.com/category/bongo/page/4/)
- 0.4.0 (M4): server-only, store fully reworked, server parts "roughly feature-complete", web UI unusable, backup/restore upgrade path. Date not on the page. — [0.4.0 notes](https://bongo-project.org/history/ReleaseNotes/0.4.0.html)
- 0.5: existed (0.6 can be installed over 0.4 or 0.5) but has no release-notes page. — [0.6.0 notes](https://bongo-project.org/history/ReleaseNotes/0.6.0.html)
- 0.6.0: CMake build, simplified libraries, dead imported code removed, no web UI; 0.7 planned for "the start of October" under a time-based release process (year not given). — [0.6.0 notes](https://bongo-project.org/history/ReleaseNotes/0.6.0.html)
- A Fedora package review for bongo was opened in February 2008 (Red Hat bug 428925, "An easy-to-use mail and calendar system"). — [fedora-package-review list, 22 Feb 2008](https://listman.redhat.com/archives/fedora-package-review/2008-February/067262.html)
- Bongo was shown at linux.conf.au and SCALE 6x (early 2008), with an rPath-built Bongo VM appliance. — [Alex Hudson, "Aftermath of 0.3"](https://www.alexhudson.com/2008/09/22/aftermath-of-03/); [SCALE 6x exhibitor page](https://socallinuxexpo.org/scale6x/conference-info/exhibitions/Bongo-Project/index.html)
- Google Summer of Code pages exist for 2007 and 2008. — [bongo-project.org/history](https://bongo-project.org/history/)

### Inferences
- Shipped and usable at some point: SMTP/IMAP/POP3 server, queue with spam/virus hooks, web mail + calendar (Hula 2006 SVN and Bongo 0.1-0.3), web admin (Hula port 89; Bongo 0.3 partial). Never shipped: CalDAV, virtual domains in final form, finished Hawkeye, a stable Dragonfly, 1.0 of either project.

### Gaps
- Exact dates for Bongo 0.1, 0.4, 0.5, 0.6 and whether 0.7 was ever released: not found. Hula's own snapshot/pre-release version numbers (the project published dated snapshots and distro packages) were not found in readable sources.

---

## 6. How was it installed and administered, and why was it called lightweight?

### Takeaway
Install was three steps: build or install packages, run one setup command with a domain name, start one manager. Administration was a browser on a dedicated port plus a small CLI. That, self-contained storage with no external database, and the single manager were the "lightweight" case; contemporary press framed it mostly as "lightweight versus GroupWise/Exchange" rather than benchmarking it.

### Cited Findings
- [Hula, Ubuntu packages] `apt-get install hula*`; `hulasetup --domain=localhost`; `/etc/init.d/hula start`; web admin at http://localhost:89/ with default login admin / hula; webmail at http://localhost:8080/. — [Ubuntu Forums how-to](https://ubuntuforums.org/showthread.php?t=689657)
- [Hula, source] `./configure --prefix=/opt/hula` (or /usr/local/hula), `hulasetup --domain=your.domain.com` (defaults to localhost.localdomain; a DNS server can also be given), `hulasetup --http=8080` to move the web port when Apache holds 80; then `hulamanager`. Build dependencies were few; openssl is the one named. — [element14 blog, Hula on Ubuntu 5.10 and Arch](https://element14.wordpress.com/category/hula/); [element14 Arch post](https://element14.wordpress.com/category/arch-linux/)
- [Hula] hulasetup accepted port options for each service so Hula could coexist with existing servers; an early SVN complaint was that the inbound mail port could not be changed. — [Gentoo forums thread](https://forums.gentoo.org/viewtopic-t-295854-start-0.html)
- [Hula] Web admin was a tree (Internet Services > the "Messaging Server" object > per-agent objects such as SMTP Agent) reflecting the directory objects. — [Ubuntu Forums how-to](https://ubuntuforums.org/showthread.php?t=689657)
- [Hula] Feature list repeated in how-tos: email with shared folders; web, POP3 and IMAP access; calendaring with shared calendars; browser-based administration. — [element14 blog](https://element14.wordpress.com/category/hula/)
- [Bongo 0.3] `./configure --prefix=/usr/local/bongo; make; make install`, then `./sbin/bongo-setup` and `./sbin/bongo-config install`. bongo-setup's key generation was slow on low-entropy machines. — [0.3.0 notes](https://bongo-project.org/history/ReleaseNotes/0.3.0.html)
- [Bongo 0.6] CMake build, a dedicated `bongo` system user, `bongo-config install` after `make install`. — [0.6.0 notes](https://bongo-project.org/history/ReleaseNotes/0.6.0.html)
- [Bongo] `bongo-config`: add/remove users and change passwords; install base data on first setup or reinstall; generate crypto material; check version information online; update local time-zone data. — [Bongo wiki: BongoConfig](https://bongo-project.org/history/AdministrationGuide/BongoConfig.html)
- [Bongo] Start/stop through `/etc/init.d/bongo start|stop`. — [DirectoryStructure](https://bongo-project.org/history/AdministrationGuide/DirectoryStructure.html)
- [Bongo, planned] Hawkeye web admin, styled on Dragonfly's look and framework: manage users, hosted domains, turn agents on/off, key agent settings (ports, TLS on/off), generate or load TLS certificates, tell the admin when a restart is needed (instant apply considered doubtful), restart from the UI, basic stats (mail in process, load) and some logs. Draft spec, not finished. — [Bongo wiki: Hawkeye](https://bongo-project.org/history/Development/Hawkeye.html)
- [Hula] Messman: Novell and others in the Linux community saw a need for a "lightweight" collaboration server alongside high-end GroupWise. — [eWeek, 15 Feb 2005](https://www.eweek.com/servers/novell-unveils-hula-open-source-collaboration-project/)
- [Hula] Positioned as low-cost, standards-based, for carriers and outsourced mail/calendar; goal of a mail and calendar server designed "with the end-users in mind". — [Novell press release](https://wwwstage.microfocus.com/about/press-room/article/2005/pr05014/); [Linux Today/linuxedge, 5 Sep 2006](https://www.linuxtoday.com/infrastructure/linux-edge-first-look-hula-mail-calendar-server-svn/)
- [Bongo] Self-description: a free, community-developed mail and calendar system aiming to make mail and calendars more useful and sharing easier "without becoming a groupware suite or enterprise platform"; tagline "easy-to-use mail and calendar system ... simple yet powerful user interface". — [Bongo original home page](https://bongo-project.org/history/original-home.html); [OSDN/Freshmeat entry](https://de.osdn.net/projects/freshmeat_bongo/)
- [Hula] InfoWorld (Feb 2005) did not call Hula lightweight; it framed Exchange's weakness as price, and was "reservedly optimistic". — [InfoWorld, 25 Feb 2005](https://www.infoworld.com/article/2212464/can-novell-sponsored-hula-take-down-exchange.html)
- [Hula] A user comment in Nov 2006 rated the web UI for both admin and users as reasonably good; another called Dragonfly "gorgeous" and a candidate SquirrelMail replacement. — [OSNews comments](https://www.osnews.com/story/14078/novell-to-combine-ifolder-hula-into-maui/); [Slashdot, 28 Nov 2006](https://linux.slashdot.org/story/06/11/28/1958210/__SLASHLINK__)

### Inferences
- What made it feel simple: (a) no external pieces (no separate MTA, no SQL server, no Java app server), unlike Zimbra or Open-Xchange stacks of the time; (b) one setup command taking essentially one argument, the domain; (c) one supervisor; (d) admin in a browser on its own port with a default account; (e) every service port overridable at setup so it could sit next to existing servers. The comparison to Zimbra/Open-Xchange is my inference; no fetched article made a side-by-side.
- An Arch forum log shows `mono` consuming CPU during Hula start in Feb 2006, hinting that some 2006 SVN component used Mono; unconfirmed and not seen elsewhere.
- For Fedora today: the supervisor role belongs to systemd (one unit or a target with per-agent units), setup should be an idempotent CLI, and port 89-style privileged admin ports are unnecessary.

### Gaps
- No `bongo-admin` command-line tool was confirmed in fetched pages (the wiki documents bongo-config, bongo-setup, bongo-manager, bongo-storetool, bongo-queuetool). It may exist in the source tree.
- The Bongo Install/InstallFromSource page content (dependency list) was not retrievable through the fetch tool.

---

## 7. Language, size, licence, build system, repository layout, last commit

### Takeaway
The donated code was 200,000+ lines of C from NetMail; Bongo added Python for tooling and the web tier, built with autotools until 0.6 switched to CMake. Licence statements conflict between sources. The GitHub repository named in the brief now contains a 2026 Go reimplementation under AGPL-3.0 with rewritten history, so the legacy C tree and its last-commit date could not be inspected there.

### Cited Findings
- 200,000+ lines donated. — [Novell press release](https://wwwstage.microfocus.com/about/press-room/article/2005/pr05014/)
- Licence at launch: LGPL and MPL (dual). — [Novell press release](https://wwwstage.microfocus.com/about/press-room/article/2005/pr05014/); [eWeek](https://www.eweek.com/servers/novell-unveils-hula-open-source-collaboration-project/). Contradicted by Wikipedia's infobox, which says GNU GPL. — [Wikipedia](https://en.wikipedia.org/wiki/Hula_(software))
- Novell required a contributor agreement that "put a few hackers off" (Hudson). — [Alex Hudson blog index p.16](https://www.alexhudson.com/blog/page/16/)
- Original Bongo: C and Python, 2007 to 2010. — [bongo-project.org/history](https://bongo-project.org/history/)
- Build: autotools (`autogen.sh`, `./configure --prefix`) through 0.3/0.4; an "Autogen Options" wiki page exists; CMake from 0.6. — [DirectoryStructure](https://bongo-project.org/history/AdministrationGuide/DirectoryStructure.html); [0.6.0 notes](https://bongo-project.org/history/ReleaseNotes/0.6.0.html)
- Only confirmed legacy path: `src/agents/generic`. — [Development/Agent](https://bongo-project.org/history/Development/Agent.html)
- Legacy binary names seen in sources: bongo-manager, bongo-config, bongo-setup, bongo-storetool, bongo-queuetool, bongostore, bongoqueue, bongosmtp (+ outbound bongosmtp_o/bongosmtpc), bongoimap, bongopop3, bongocalcmd, bongodmc (removed), bongoconnmgr; library msgapi. — sources cited in sections 1, 2 and 6
- Bongo joined the Software Freedom Conservancy (Wikipedia gives 2008; its cited source is the Hudson post whose date is unreliable); Conservancy agreement pages are in the wiki archive. — [Wikipedia](https://en.wikipedia.org/wiki/Hula_(software)); [wiki index](https://bongo-project.org/history/)
- [Bongo-Go, 2026] github.com/bongo-project/bongo now holds a Go reimplementation: top-level `cmd/`, `internal/`, `proto/`, `deploy/`, `docs/`, `prds/`, `scripts/`, `test/`, `testdata/`, `go.mod`, `Makefile`, `CLAUDE.md`, `AGENTS.md`; 959 commits on main; AGPL-3.0; history rewritten on 2026-10-26 before going public; current release v0.20.0; single Go binary, Raft + Pebble, content-addressed blobs, per-user SQLite/Bleve, HTMX web UI; a second repo bongo-project/bongo-project exists (website). The README does not say where the C code went. — [GitHub repo](https://github.com/bongo-project/bongo); [README](https://github.com/bongo-project/bongo/blob/main/README.md); [bongo-project.org](http://bongo-project.org/); [history page](https://bongo-project.org/history/)
- Wikipedia's reference to the GitHub repo is dated 10 January 2025 and described activity as abandoned, i.e. the Go takeover happened after that. — [Wikipedia](https://en.wikipedia.org/wiki/Hula_(software))

### Inferences
- Anyone wanting the legacy C/Python source must look for it elsewhere: an old branch or tag in the same repo (not visible from the default view), a fork made before October 2026, distro source packages (the 2008 Fedora review, Debian/Ubuntu `hula` packages), or the Gna!/Novell Forge SVN mirrors. The coordinator should not tell the user the linked repo contains the Hula-descended code without checking branches.
- The Go project is itself a living precedent for exactly what the user wants (a modern single-binary reimagining of Bongo); its design choices (embedded KV + blobs + rebuildable per-user SQLite and full-text) are a useful comparison point for a Rust design, and its AGPL licence matters if any code or docs are reused.

### Gaps
- Full legacy tree layout (src/agents/*, src/libs/*, src/www), line counts by language, and the last legacy commit date: not verifiable; GitHub org page rate-limited, default branch is the Go code.
- Whether Bongo relicensed (GPL vs LGPL) is unresolved.

---

## 8. Why did Novell withdraw, what happened with Messaging Architects, why did Bongo fork, and why did it stop?

### Takeaway
Novell pulled its full-time engineers on 28 November 2006 because it could not find a market: prospects already had mail servers, and adopting Hula for its web UI meant duplicating SMTP/IMAP/POP. The community, led by Alex Hudson, forked as Bongo on 13 January 2007; Novell then announced (30/31 January 2007) that Messaging Architects of Montreal would acquire NetMail and lead Hula. Bongo ran as a small volunteer project until about 2010 and faded without a stable release.

### Cited Findings
- 28 Nov 2006: Peter Teichman posted to hula-general that Novell would no longer have anyone on Hula full time; the team had judged the opportunity not worth the investment; the web interface was the most interesting part; "nearly every organization we've talked to already has a mail infrastructure"; using Hula for webmail meant duplicating existing SMTP/IMAP/POP setups; the team hoped someone from the community would lead; staff moved to other Novell jobs. — [InfoWorld, Nancy Gohring, 29 Nov 2006](https://www.infoworld.com/article/2195355/novell-pulls-plug-on-hula-collaboration-server-project-2.html)
- The timing, weeks after the Novell-Microsoft agreement, drew conspiracy commentary; others pointed out Novell's real Exchange competitor was GroupWise, not Hula. — [LinuxQuestions blog, 28 Nov 2006](https://jeremy.linuxquestions.org/2006/11/28/novell-dumps-the-hula-project); [OSNews comments](https://www.osnews.com/?p=16586)
- The Register's verdict: an example of dumping code into open source without an identified market. — [The Register, 29 Nov 2006 (search-result text only)](https://www.theregister.co.uk/2006/11/29/novell_hula_microsoft/)
- Community experience under Novell: staff reassigned without notice, SVN write access nearly impossible to obtain, some artwork was Novell property, software stuck between the old UI and Dragonfly. — [ploum.net, 30 Jan 2008](https://ploum.net/182-somewhere-in-the-21st-century-a-little-bongo-history/index.html)
- Fork: planned in advance in case Novell went silent; happened on 13 January 2007 under the name Bongo. — [ploum journal, linuxfr, 16 Feb 2007 (search-result text)](https://linuxfr.org/users/ploum/journaux/projet-bongo-fork-de-hula-news-refus%C3%A9e)
- Messaging Architects: agreement to acquire NetMail and take over Hula leadership announced 30 Jan 2007 (linuxfr, HandWiki) or 31 Jan 2007 (Wikipedia, citing itbusiness.ca "Montreal firm takes over Novell's NetMail, Hula project"). MA had been an early Hula contributor and hired former Hula engineers. — [Wikipedia](https://en.wikipedia.org/wiki/Hula_(software)); [SCALE 6x Bongo page](https://socallinuxexpo.org/scale6x/conference-info/exhibitions/Bongo-Project/index.html)
- A Wikipedia talk-page comment (May 2007) says an MA fork of Hula effectively predated the cancellation by a year or more, and that Bongo descends from "Dragonfly-era" Hula. — [Wikipedia talk page](https://en.wikipedia.org/wiki/Talk:Hula_(software))
- Hudson on why Bongo stayed separate: Novell had not run Hula like a true free software project, and the Novell contributor agreement remained. — [Alex Hudson blog index p.16](https://www.alexhudson.com/blog/page/16/)
- The Hula website went down in late 2007 after announcing the transfer to MA. — [Wikipedia](https://en.wikipedia.org/wiki/Hula_(software))
- Bongo slowed by inherited code quality and a higher stability bar ("nobody will accept losing an email"), per ploum; by Hudson's own account M3 took five months and "we did bite off a bit more than we could easily chew". — [ploum.net](https://ploum.net/182-somewhere-in-the-21st-century-a-little-bongo-history/index.html); [Alex Hudson blog index](https://www.alexhudson.com/category/bongo/page/4/)
- End: the project's own site gives the original Bongo's lifespan as 2007 to 2010; Wikipedia says activity "seems to have been abandoned". — [bongo-project.org/history](https://bongo-project.org/history/); [Wikipedia](https://en.wikipedia.org/wiki/Hula_(software))

### Inferences
- No source gives a stated reason for Bongo stopping. The evidence points to volunteer capacity: one lead doing the store rewrite, config migration and manager rework, a web UI that had to be thrown away, and three consecutive releases (0.4-0.6) with no usable web client, which removed the feature that attracted users.
- Lesson for the rebuild: Hula's differentiator was the interface, but the server's value depended on being adoptable alongside existing mail infrastructure. A design that lets the web/collaboration tier run against existing IMAP/SMTP as well as its own store would answer Teichman's objection directly.

### Gaps
- Teichman's original mailing-list post and the itbusiness.ca article are only on archive.org (blocked). The date discrepancy (30 vs 31 Jan 2007) is unresolved.
- No announcement of Bongo's end, no last-commit date, and no confirmed date for joining the Software Freedom Conservancy were found.
