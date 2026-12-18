# Google Wave feature inventory (2009-2012) and Apache "Wave in a Box" coverage

Status tags used on every feature line:
- **[A]** announced or demonstrated only (no evidence found that it shipped as shown)
- **[G]** shipped in Google's hosted service (wave.google.com preview / sandbox)
- **[W]** present in open-source Wave in a Box (WIAB) / Apache Wave
- **[W-no]** a source states it is absent from WIAB
- **[W?]** no source found either way (treat as unverified)

Research date: December 2026. Source dates are given inline. Pages that could not be fetched are listed under Gaps in the relevant section. Where a fact comes only from a search-result snippet (page not fetched in full), it is marked "(snippet)".

---

## 1. What was demonstrated at the Google I/O 2009 announcement (core user features)

### Takeaway
The 28 May 2009 keynote showed a three-pane, Gmail-like client built around hosted conversations ("waves") with live per-character typing, inline threaded replies, playback, drag-and-drop media, private replies, embedding, and robot-driven services (spell-check, link detection, translation). Most of the conversation and editing features shipped in the hosted preview; several demo items (browser-native drag-and-drop, polished translation) were rougher in practice.

### Cited Findings

**Framing and people**
- Wave was unveiled on day 2 of Google I/O, 28 May 2009, as a "personal communication and collaboration tool" (Vic Gundotra's introduction) — [keynote transcript, Amara](https://amara.org/subtitles/OGzjCNWXhzSj/en/1/download/Google%20Wave%20Developer%20Preview%20at%20Google%20IO%202009.en.srt)
- Presenters: Lars and Jens Rasmussen and product manager Stephanie Hannon; pitched as product, platform, and protocol (blog summary, 15 Jun 2009) — [2cooltools](https://2cooltools.blogspot.com/2009/06/google-wave-spelly-linky-rosey-and-much.html)
- Lars Rasmussen said work began two years earlier from the premise of what email would look like if invented today (28 May 2009) — [InternetNews](https://www.internetnews.com/software/is-googles-wave-the-write-stuff/)
- Prototype codename was "Walkabout"; about 6,000 developers got early access after I/O (retrospective, Apr 2020, secondary) — [Gigazine](https://gigazine.net/gsc_news/en/20200411-why-google-wave-failed)

**Client layout**
- [G] Left sidebar "Navigation" plus contacts list drawn from Google Contacts; central wave inbox; wave panel opening to the right (28 May 2009) — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision)
- [G] Three panes described in the preview: contacts and navigation left, browsable wave list middle, open wave right (2009) — [Computerworld](https://www.computerworld.com/article/1448940/google-wave-it-s-innovative-but-is-it-truly-useful.html)
- [G] Inbox shows participant faces per thread and unread indicators counting any new content, not only new messages — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision)
- [G] Dashboard had customised folders and saved searches, a contacts area, and a wave list (developer preview review, 9 Aug 2009) — [eWeek](https://www.eweek.com/enterprise-apps/review-google-wave-doesn-t-make-much-of-a-wave-yet/)
- [G] Multiple waves could be open at once; the window-tiling arrangement was judged puzzling (dev preview hands-on, 6 Aug 2009) — [Engadget via AOL](https://www.aol.com/news/2009-08-06-google-wave-dev-preview-hands-on-and-impressions.html)
- [G] By default the screen had four panels (book excerpt, Victor Lombardi, "Why We Fail") — [UX Magazine](https://uxmag.com/articles/book-excerpt-why-we-fail)

**Conversation model**
- [G] A wave consists of messages ("blips"); replies can be placed anywhere in the wave; waves can link to other waves; wiki-like editing of any message — [Wikipedia, orientation only](https://en.wikipedia.org/wiki/Google_Wave)
- [G] Inline replies: type directly beneath a message or beneath a specific part of it, with no separate composer — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision)
- [G] Terminology: top-level conversations are "waves", sub-threads are "wavelets" (Ars Technica hands-on summary, 30 Sep 2009, via HN discussion) — [Hacker News](https://news.ycombinator.com/item?id=852051)
- [G] Live character-by-character typing between online participants — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision); [Google official blog, 4 Aug 2010](https://googleblog.blogspot.ca/2010/08/update-on-google-wave.html)
- [A] "Draft mode" to hide typing until ready to send was described at launch — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision). No source found confirming it shipped (see Gaps).
- [G] Concurrent wiki-style editing with each editor's name shown in a coloured box next to live edits — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision)
- [G] Private side conversation with a subset of participants, kept inside the wave's context — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision); [InternetNews](https://www.internetnews.com/software/is-googles-wave-the-write-stuff/)
- [G] Adding people by dragging a contact picture into the wave — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision)
- [G] Unread-change awareness: participants see when there is a message or edit they have not yet seen — [InternetNews](https://www.internetnews.com/software/is-googles-wave-the-write-stuff/)

**Playback / history**
- [G] Playback rewinds a wave and replays how it evolved; intended for latecomers catching up — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision); [eWeek](https://www.eweek.com/de/development/google-unveils-google-wave/)
- [G] History could be searched by type of change or by user — [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)

**Media and attachments**
- [G, with caveat] Drag-and-drop photos from desktop, appearing as thumbnails for all participants, with retitling and slideshow view; at launch this needed Gears or an add-on — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision)
- [G] File attachments shown as small thumbnails; images open as overlays in the client; images addable via file button, desktop drag-and-drop, or an integrated Google Search gadget in the rich-text toolbar; YouTube video via search gadget or pasted URL; movie files attachable (O'Reilly "Google Wave: Up and Running", 2010) — [O'Reilly ch. 4](https://www.oreilly.com/library/view/google-wave-up/9781449378646/ch04.html); [O'Reilly "Getting Started" ch. 4](https://oreilly.com/library/view/getting-started-with/9781449379896/ch04.html)
- [G] Attachments stay attached to the wave for late-added participants, unlike email replies (eWeek, 2009) — [eWeek](https://www.eweek.com/enterprise-apps/10-persistent-messaging-problems-that-google-wave-solves/)

**Smart services shown in the keynote**
- [G as robot/agent; W-no] "Spelly": context-aware spell-checker (distinguishes e.g. to/too, their/they're) — [2cooltools](https://2cooltools.blogspot.com/2009/06/google-wave-spelly-linky-rosey-and-much.html); [UX Magazine](https://uxmag.com/articles/book-excerpt-why-we-fail); absent from open source — [Apache Wave FAQ](https://cwiki.apache.org/confluence/display/WAVE/FAQ)
- [G; W-no probable] "Linky": detects and creates links as you type — [2cooltools](https://2cooltools.blogspot.com/2009/06/google-wave-spelly-linky-rosey-and-much.html); FAQ says it "will probably not" be included — [Apache Wave FAQ](https://cwiki.apache.org/confluence/display/WAVE/FAQ)
- [A, later partial G] "Rosy": translates as you type; in the preview the translation robot was "not fully developed as shown in the video" and was reachable as a robot ("Aunt Rosie") that inserted a language drop-down into the blip — [DMXzone](https://www.dmxzone.com/go/17237/google-wave-changing-the-world-as-you-know-it/page3.htm); [Hawksey, Dec 2009](https://hawksey.info/blog/2009/12/educational-extensions-robots-and-gadgets-for-google-wave/)
- Google's own blog (repost dated 12 Mar 2010) says Bloggy and Rosy were shown in the I/O video as demonstrations to encourage developers — [repost of Google Wave blog](https://jsfavorite.blogspot.com/2010/03/google-wave-blog_12.html)
- [G] Live search: results update as the query is edited — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision)
- [A/G] Keynote demos also included a chess gadget and a Twitter integration ("Twave"/"twephanie" account) — [Google Developers Blog, 4 Jun 2009](https://developers.googleblog.com/2009/06/google-wave-google-io.html); [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision)

**Embedding, publishing, openness (as announced)**
- [G] Waves embeddable in blogs/sites; [A] visitor participation via anonymous access, a site's own sign-in, or Google account was described at launch — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision)
- [A] Published public waves indexable by Google's crawler, with a visible in-wave public indicator — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision)
- [A at launch; later W] Self-hosting by companies or individuals; plan to open-source and publish the protocol at waveprotocol.org — [TechCrunch](https://techcrunch.com/2009/05/28/google-wave-drips-with-ambition-can-it-fulfill-googles-grand-web-vision); [ANU Link list quoting Google blog, May 2009](https://mailman.anu.edu.au/pipermail/link/2009-May/016124.html)
- Client built with GWT to look and feel like a desktop app — [Google Developers Blog, 4 Jun 2009](https://developers.googleblog.com/2009/06/google-wave-google-io.html)

### Inferences
- The reimplementation checklist for "core Wave" is: wave/wavelet/blip model, inline threaded replies at arbitrary positions, per-character live co-editing with author indicators, per-user read/unread state at blip level, playback over a full operation history, attachments with thumbnails and gallery view, participant add by drag, private sub-conversations, inbox with live search, folders and saved searches.
- Spelly, Linky, and Rosy were server-side agents/robots rather than client features, so a rebuild can treat them as optional pluggable services.

### Gaps
- Tags, "follow/unfollow", mute, archive, and trash as first-class inbox features: I recall these from the hosted client, but found no fetched source stating them directly for Google Wave (Walkaround's page mentions archiving and muting as planned inbox features, see section 5).
- Whether "draft mode" ever shipped in the hosted client: no source found.
- The Lifehacker/"Complete Guide to Google Wave" (completewaveguide.com) was not fetched; it would be the best single source for folder, tag, and search-operator detail.
- Original Ars Technica hands-on (29 Sep 2009) was not fetched directly; only syndication headers and an HN discussion were seen.

---

## 2. Extension mechanisms: robots, gadgets, Embed API, Data API, Active Robot API; notable extensions

### Takeaway
Wave had two extension types, robots (server-side automated participants speaking an HTTP/JSON event protocol) and gadgets (OpenSocial-based mini-apps with shared state inside a wave), plus an Embed API, an attachments/media API, and a Data API for alternative clients. Robots API v2 (2 Mar 2010) added the Active API, context, filtering, error reporting, and proxying-for, and replaced v1 by 30 Jun 2010.

### Cited Findings

**Robots**
- [G] Robots are automated participants that can read and edit waves, add/remove participants, and create blips or waves; example: publishing a wave to a blog and syncing comments — [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)
- [G] Robots are added to a wave like a contact by address (e.g. Bloggy `blog-wave@appspot.com`, Tweety `tweety-wave@appspot.com`); early robots were hosted on App Engine — [DMXzone](https://www.dmxzone.com/go/17237/google-wave-changing-the-world-as-you-know-it/page3.htm); [O'Reilly ch. 4](https://www.oreilly.com/library/view/google-wave-up/9781449378646/ch04s02.html)
- [G] Protocol model: the server sends event notifications to a robot according to its declared capabilities; the robot answers with operations that modify the wave; transport is HTTP using the Wave Robot Wire Protocol — [O'Reilly ch. 6](https://www.oreilly.com/library/view/google-wave-up/9781449378646/ch06s03.html); [O'Reilly ch. 5](https://www.oreilly.com/library/view/google-wave-up/9781449378646/ch05s02.html)
- [G] Robot Wire Protocol: robots register interest, receive events in JSON message bundles, and respond via JSON-RPC or the client libraries; third parties could write libraries in other languages (InfoQ, May 2010) — [InfoQ](https://www.infoq.com/news/2010/05/Robots-API-v2)
- Draft of the Robot Wire Protocol was posted for feedback on 4 Nov 2009 — [Google Groups](https://groups.google.com/g/google-wave-api-notify/c/qawnj0B0GKM)
- [G] Robots API v2 released 2 Mar 2010 with Java and Python client libraries; sample robots Stocky, Submitty, Twitter-Searchy; a forum robot "Botty" — [Google Wave Developer Blog](https://googlewavedev.blogspot.com/2010/03/introducing-robots-api-v2-rise-of.html)
- [G] v2 features: Active API (push into waves without waiting for a user event; replaces the deprecated cron API), Context (choose how much wavelet data arrives per event, from the affected blip to all), Filtering (choose which events are delivered), Error reporting (register for failed-operation errors), Proxying-For (attribute actions to another user); later additions: bundled annotations, inline blip positions, read-only roles via API. v2 is not backward compatible; v1 retired 30 Jun 2010 — [InfoQ](https://www.infoq.com/news/2010/05/Robots-API-v2); [Softpedia](https://news.softpedia.com/news/Google-Wave-Robots-Get-Smarter-136482.shtml)
- [G] Active API let robots create new waves and add content at any time; JSON-RPC endpoints differed for sandbox and preview — [O'Reilly ch. 6](https://www.oreilly.com/library/view/google-wave-up/9781449378646/ch06s03.html); [Google Groups, May-Jun 2010](https://groups.google.com/g/google-wave-api/c/GNJBBFOgzMc)
- Aug 2009 roadmap from the API team: more "active" robots, better multi-wave access, robot debugging tools, wider Embed API — [Google Groups, 12 Aug 2009](https://groups.google.com/g/google-wave-api/c/ZsvAoETaacw)
- [G] v2 robots highlighted 27 Apr 2010: "robot-robot" (write robot code inside a wave), "as-a-robot", and "Mr. Ray", which used proxying-for plus the Active API to bring email-only people into a wave — [Google Wave Developer Blog](https://googlewavedev.blogspot.com/2010/04/api-v2-robots-have-risen-check-them-out.html)
- A Go robot shown at I/O 2010 was described as the first robot running on a non-App Engine server — [Google Developers Blog, 7 Jun 2010](https://developers.googleblog.com/2010/06/google-wave-at-io-learn-new-apis-build.html)

**Gadgets**
- [G] Gadgets are interactive apps embedded in a wave, many built on OpenSocial; examples: sudoku, microblog posting, RSVP — [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)
- [G] In the preview a gadget was added by pasting its URL; there was no in-client gadget browser at first, only a Google-supplied wave listing a handful — [Computerworld](https://www.computerworld.com/article/1448940/google-wave-it-s-innovative-but-is-it-truly-useful.html)
- [G] Extension installers bundled robots, gadgets, and UI elements for installation into the client; over 150 extensions were built — [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)
- [G] Extensions Gallery launched (around the v2 release, Mar 2010) with 15-18 entries: Wave Sudoku, Extension Installer (developers), Colcrop (game), Yellow highlighter, Napkin gadget (doodles), Waffle (date picker), Iframe gadget (embed web pages), Yes/No/Maybe gadget, Map gadget, Video Chat Experience, Phone Conference, Mind Map gadget, Likey gadget (like/dislike), Pollo gadget (surveys), Take-out gadget, AccuWeather — [CMSWire](https://www.cmswire.com/cms/web-content/introducing-the-google-wave-extensions-gallery-006953.php); [ReadWrite](https://readwrite.com/google_wave_extensions_gallery_launches/)
- [G] Extensions could be installed and uninstalled from the client (uninstall under Settings); Yes/No/Maybe came installed by default — [Pocket-lint](https://www.pocket-lint.com/apps/news/google/102748-google-wave-gets-extensions-functionality); [Clubic](https://www.clubic.com/actualite-330024-google-wave-extensions-gallery.html)

**Notable robots and gadgets**
- Bloggy (robot, Python): publishes a wave to a blog page and keeps it updated live — [O'Reilly](https://www.oreilly.com/library/view/google-wave-up/9781449378646/ch04s02.html)
- Tweety the Twitbot (robot): Twitter account access from a wave; Aunt Rosie (translation robot); Poll gadget (add/remove options, votes per participant, chart of results); Nimbb (webcam recording); Voicy (voice recording); oxyxy (collaborative LaTeX) — [Hawksey, Dec 2009](https://hawksey.info/blog/2009/12/educational-extensions-robots-and-gadgets-for-google-wave/)
- Launch-preview extensions (Sep 2009): AccuWeather forecast gadget, LabPixies Sudoku, Google's own Yes/No/Maybe and Google Maps gadgets — [repost of Google Wave blog, 12 Mar 2010](https://jsfavorite.blogspot.com/2010/03/google-wave-blog_12.html)
- Partner prototypes: Ribbit voice conferencing, 6rounds video conferencing, Lonely Planet "Trippy" trip planner, SAP "Gravity" business-process modelling, a Salesforce app, a MediaWiki integration — [eWeek](https://www.eweek.com/enterprise-apps/nine-google-wave-prototypes-extensions-include-sap-salesforce-com-apps/); [eWeek](https://www.eweek.com/de/enterprise-apps/google-wave-launches-extensions-to-crank-up-software-development/)
- I/O 2010 demos: ProcessWave (collaborative UML editor gadget), "Mr. Release" enterprise extension, robots converting waves to/from PowerPoint via the attachments API — [Google Developers Blog, 7 Jun 2010](https://developers.googleblog.com/2010/06/google-wave-at-io-learn-new-apis-build.html)
- Third-party desktop notifier Waveboard (Growl, Dock badges) existed by Oct 2009 — [TidBITS, 11 Mar 2010](https://tidbits.com/2010/03/11/why-google-wave-needs-a-major-overhaul/)

**Embed API, Data API, attachments API, WaveThis**
- [G] Embed API: place a wave on an external site; in the dev preview the Wave ID was taken from a Debug menu and pasted into sample embed code — [eWeek, 9 Aug 2009](https://www.eweek.com/de/enterprise-apps/review-google-wave-doesn-t-make-much-of-a-wave-yet/)
- [G] Announced around I/O 2010 (May 2010): open sign-ups, attachments (media) API for retrieving/creating attachments, Data API for notifiers and alternative clients, "WaveThis" sharing integration, and open-sourcing of the rich-text editor — [Google Developers Blog, 7 Jun 2010](https://developers.googleblog.com/2010/06/google-wave-at-io-learn-new-apis-build.html)
- [G] The Data API accepted the Robots v2 operations when prefixed with `wave.`, though some (e.g. `wavelet.participant.add`) returned 501 not implemented (developer blog, May 2010) — [antimatter15](https://antimatter15.com/wp/2010/05/google-wave-data-api-supports-all-robots-v2-operations/)
- Apache FAQ describes the Embed API as essentially the normal client with the other panels hidden — [Apache Wave docs FAQ](https://apache.googlesource.com/incubator-retired-wave-docs/+/654771271188f2d583b4941be609e9d505f4ffef/source/developer/faq.rst)

### Inferences
- A rebuild needs one operation vocabulary exposed three ways: event-driven (passive robots), push (active robots with OAuth-style credentials), and user-delegated (Data API). Google's own Data API reused the robot operation set, which suggests a single RPC surface is sufficient.
- Gadget "shared state" is a per-gadget key/value map stored in the wave document and synchronised by the same OT machinery; this follows from gadgets being wave content, though the exact state API was not fetched (see Gaps).

### Gaps
- Full Robots API event list (e.g. wavelet participants changed, blip submitted, document changed, form button clicked) and operation list: the code.google.com/apis/wave docs were not fetched; the list must be taken from archived docs or the Apache source.
- Authentication details (OAuth for Active API and Data API): not confirmed in a fetched source.
- "Polly" (poll robot) and "Bouncy" were not found by name in fetched sources; poll functionality is documented as "Poll gadget"/"Pollo".
- Gadget state API specifics (`wave.getState()`, state deltas, participant callbacks) and Robots API v1 `capabilities.xml` format: not fetched.

---

## 3. Features that arrived after the initial preview

### Takeaway
Between January and May 2010 Google added access control (read-only, groups), restore from playback, email notifications, templates, participant removal, an extensions gallery, Robots v2, open sign-up, and Google Apps availability. Most were direct responses to early criticism; none arrived before the main wave of invited users had formed first impressions.

### Cited Findings
- Rollout: developer sandbox after May 2009; preview extended to about 100,000 users on 30 Sep 2009, each with invitations; federation opened to other providers 30 Oct 2009; most invitation requests accepted from 29 Nov 2009; general availability 19 May 2010 — [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)
- Preview users received eight invitations (TechRadar hands-on, 2009) — [TechRadar](https://www.techradar.com/news/internet/hands-on-google-wave-review-642324)
- [G] 20 Jan 2010: read-only participants and restore from playback (details in section 4) — [Google Wave blog](https://googlewave.blogspot.com/2010/01/new-features-read-only-and-restore.html)
- [A] Jan 2010: planned "Reply-only" access level (add blips but not edit others' blips) and a bulk-permission UI — [Google Wave blog](https://googlewave.blogspot.com/2010/01/new-features-read-only-and-restore.html); [eWeek, 21 Jan 2010](https://www.eweek.com/de/enterprise-apps/google-wave-gets-read-only-wave-restoration-features/). No source found that reply-only shipped.
- [G] Mar 2010: email notifications. A Notifications menu set frequency; an email carried a short text summary and links to updated waves; waves currently open did not trigger updates; known issues included incomplete participant lists in the snippet and notifications for one's own last change (repost of Google Wave blog) — [repost](https://medialive247.blogspot.com/2010/03/google-wave.html)
- [G] Notification intervals: immediately, hourly, daily (May 2010) — [Fast Company](https://www.fastcompany.com/1639697/google-wave-preps-to-get-its-wow-back)
- [G] Apr 2010: task-specific templates shown as a six-button dashboard and under the New Wave drop-down (e.g. a Brainstorm template including the Napkin gadget); a remove-participant feature; shift-enter to finish editing — [40Tech, 27 Apr 2010](https://www.40tech.com/2010/04/27/google-wave-gets-more-useful-with-templates-remove-users-feature/); [Fast Company](https://www.fastcompany.com/1639697/google-wave-preps-to-get-its-wow-back)
- [G] Google Groups could be added to a wave to scope access/edit rights to a group — [Fast Company](https://www.fastcompany.com/1639697/google-wave-preps-to-get-its-wow-back)
- [G] 19 May 2010: Wave (Labs) made available to Google Apps domains — [Google Workspace Updates](https://workspaceupdates.googleblog.com/2010/05/google-wave-labs-available-for-google.html); [Google Cloud blog](https://cloud.googleblog.com/2010/05/google-wave-labs-available-today-to.html)
- [G] Other 2010 updates cited by eWeek: a "WaveThis" button — [eWeek, 5 Aug 2010](https://www.eweek.com/de/cloud/google-waves-failure-10-reasons-why/)
- [G] PDF export of individual waves existed by late 2011 and remained available through shutdown — [Google Help](https://support.google.com/answer/1083134?hl=en)
- Third-party email bridges predated Google's notifications: "PoppyWave" aimed to add external participants by email address, deliver updates to their mailbox, and accept replies (Aug 2009 forum thread) — [Google Groups](https://groups.google.com/g/google-wave-api/c/ZsvAoETaacw)

### Inferences
- Email notification, participant removal, and access roles were all missing for the first four to seven months of the public preview; a rebuild should treat them as launch requirements, not follow-ups.

### Gaps
- Exact date of the anonymous/logged-out read access for embedded public waves, and of the Extensions Gallery launch, were not confirmed from primary posts.
- The official Google Wave blog posts for templates and notifications were seen only via reposts and press coverage.

---

## 4. Access control and sharing semantics

### Takeaway
Until January 2010 every participant had full read-write access and could add others; sharing was by participant list only. Later Google added a two-level role (full / read-only), group participants including a special "public" group, and creator-controlled permissions. Private replies were separate wavelets with their own participant lists.

### Cited Findings
- [G] Before Jan 2010 all participants had read/write access — [Hawksey](https://hawksey.info/?p=8017)
- [G] Read-only: the wave creator toggles any participant between full access and read-only via the participant's picture at the top of the wave panel. Read-only users cannot change anything, including adding participants, but see live changes and can use playback — [Google Wave blog, 20 Jan 2010](https://googlewave.blogspot.com/2010/01/new-features-read-only-and-restore.html)
- [G] Groups, including the "public" group covering all Wave users, can be made read-only; individual permissions override group permissions in both directions — [Google Wave blog, 20 Jan 2010](https://googlewave.blogspot.com/2010/01/new-features-read-only-and-restore.html)
- [G] Permission control applies only to waves you created — [Lifehacker Japan, 2 Feb 2010](https://www.lifehacker.jp/article/100202google_wave/)
- [G] Restore from playback: anyone with full access can restore any earlier state; nothing is deleted, the restored state is appended to history, so a restore is itself reversible — [Google Wave blog, 20 Jan 2010](https://googlewave.blogspot.com/2010/01/new-features-read-only-and-restore.html)
- [G] Waves can be public or private; only invited people see a private wave — [Computerworld](https://www.computerworld.com/article/1448940/google-wave-it-s-innovative-but-is-it-truly-useful.html)
- [G] Early criticism: once invited, a participant could access the wave indefinitely, with no removal — [TechCrunch guest post, 2009](https://techcrunch.com/?p=120038); removal was added Apr 2010 — [40Tech](https://www.40tech.com/2010/04/27/google-wave-gets-more-useful-with-templates-remove-users-feature/)
- [G] Private reply wavelets are hidden from other participants; under federation, wave copies are shared only with the providers of participants; user data is not federated; transport secured with TLS; waves identified by domain plus ID — [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)
- [W] Open-source ACL model is boolean: full read-write or no access; finer ACLs were "under discussion" with no proposal (FAQ last updated 30 May 2013) — [Apache Wave FAQ](https://cwiki.apache.org/confluence/display/WAVE/FAQ)
- [G] Robots could set read-only roles through the API (v2 addition) — [InfoQ](https://www.infoq.com/news/2010/05/Robots-API-v2)

### Inferences
- The effective Google model was: wave creator is the only role administrator; roles are {full, read-only} per participant or per group; "public" is just a group participant. WIAB never implemented roles, so a rebuild that wants read-only or reply-only must design this layer itself.

### Gaps
- The literal public-participant address used to make a wave public, and the `with:public` search convention, were not confirmed in a fetched source.
- How roles interacted with private-reply wavelets and with federation was not documented in anything fetched.

---

## 5. What exists in open-source Wave in a Box versus Google-only

### Takeaway
WIAB (announced Sep 2010, Apache incubation from 1 Dec 2010, retired 15 Jan 2018 without a full release) shipped a Java server and GWT web client with live editing, inline replies, simple search, gadgets, Robots API, a pluggable store, basic auth, and federation. Google's spell-check and link agents, the Embed API, role-based ACLs, and a defined client-server protocol were never part of it.

### Cited Findings

**Timeline and scope**
- FedOne open-source project started Jul 2009 to promote the federation protocol; more code including the rich-text editor was released May 2010 — [Apache Wave incubator proposal](https://cwiki.apache.org/confluence/spaces/INCUBATOR/pages/110694471/WaveProposal)
- WIAB reported 3-7 Sep 2010: server plus web client with wave panel, persistent wave store, search, gadget/robot/Data API support, and import of existing Google Wave data; functionality "pared down" from Google Wave — [Linux Magazine, 7 Sep 2010](https://www.linux-magazine.com/Online/News/Google-Wave-Gets-Server-Web-Client)
- WIAB targeted hosting waves for a small company or community (10 Nov 2010) — [Google Open Source Blog](https://opensource.googleblog.com/2010/11/adding-robots-to-wave-in-box.html)
- Entered Apache incubation 1 Dec 2010; site created 19 Feb 2011; retired 15 Jan 2018 — [Apache Incubator status](https://incubator.apache.org/wave/)
- Last preview release 0.4-rc10 on 10 Oct 2014; never reached a full release; SwellRT fork proposed as a rescue in 2016-2017 and continued independently — [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)
- README: standalone wave server and rich web client, the Apache Wave reference implementation; requires Java 6; client served at localhost:9898 — [Apache SVN README](https://svn.apache.org/repos/asf/incubator/wave/trunk/README)
- No prebuilt binaries; build with Ant and Java 6; App Engine not supported — [Apache Wave FAQ](https://cwiki.apache.org/confluence/display/WAVE/FAQ)

**Present in WIAB [W]**
- Web client to create, edit, and search waves; gadget support exposing the Wave Gadgets API (gadget implementation contributed to Apache Shindig); a console/command-line client — [Apache proposal](https://cwiki.apache.org/confluence/spaces/INCUBATOR/pages/110694471/WaveProposal)
- Server: wave hosting and storage with a replaceable default store; search indexing over the user's accessible waves; basic authentication delegable to other systems; federation via the Wave Federation Protocol; Robots API — [Apache proposal](https://cwiki.apache.org/confluence/spaces/INCUBATOR/pages/110694471/WaveProposal)
- Robots API with "most of the functionality" of Google Wave; sample robot Echoey works; wave panel supports much more of Google Wave's functionality than before (Nov 2010) — [Google Open Source Blog](https://opensource.googleblog.com/2010/11/adding-robots-to-wave-in-box.html)
- Dependencies in the initial code include Jetty, Guice, GWT, protobuf, a MongoDB driver, an OAuth library, websocket, and the Whack XMPP component library — [Apache proposal](https://cwiki.apache.org/confluence/spaces/INCUBATOR/pages/110694471/WaveProposal)
- A bundled gadget catalogue file (`jsongadgets.json`, tag wave-0.4-rc1) lists community gadgets including Yes/No/Maybe variants and a map cluster gadget — [Apache Wave source](https://apache.googlesource.com/incubator-retired-wave/+/refs/tags/wave-0.4-rc1/jsongadgets.json)
- Attachments: a non-federated attachment system is described in a whitepaper; federation of attachments was a future item — [Apache Wave FAQ](https://cwiki.apache.org/confluence/display/WAVE/FAQ)
- Agents versus robots: agents run in-process on the server; the robot proxy is an agent that relays to external robot servers over HTTP — [Apache Wave FAQ](https://cwiki.apache.org/confluence/display/WAVE/FAQ)
- File-based wave store design, with a TODO list for scaling indexing, search, and a "wave bus" — [Apache wiki, Wave store TODOs](https://cwiki-test.apache.org/confluence/x/xb2oAQ)

**Stated absent from WIAB [W-no]**
- Spelly not included; Linky probably not included — [Apache Wave FAQ](https://cwiki.apache.org/confluence/display/WAVE/FAQ)
- Embed API not in the open-source plan (workaround: modify the client to show only the wave panel) — [Apache Wave FAQ](https://cwiki.apache.org/confluence/display/WAVE/FAQ)
- No read-only or finer roles; access is all-or-nothing — [Apache Wave FAQ](https://cwiki.apache.org/confluence/display/WAVE/FAQ)
- No specified client-server protocol; effort went to federation — [Apache Wave FAQ](https://cwiki.apache.org/confluence/display/WAVE/FAQ)
- Wave documents use their own XML schema rather than HTML because HTML does not fit OT well — [Apache Wave FAQ](https://cwiki.apache.org/confluence/display/WAVE/FAQ)

**Walkaround (Google engineers' App Engine variant, 2011-2012)**
- Supported: live collaborative rich-text editing, diff-on-open, inline replies, avatars, wave gadgets, attachments, full-text search; robots and inbox features (archive, mute) in progress; not supported: Wave extensions, federation, private replies, folder management; included an experimental import of a user's waves from Google (snippet; page fetch returned only an archive shell) — [Google Code Archive: walkaround](https://code.google.com/archive/p/walkaround); [Google Help](https://support.google.com/answer/1083134?hl=de)

**Other open implementations and derivatives**
- Kune, Rizzoma, SwellRT, PyOfWave listed as wave-compatible or derived projects — [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)
- A community Wave Extensions Gallery indexed gadgets and robots for Google Wave, WIAB, Walkaround, Rizzoma, and Kune — [Chrome Web Store listing](https://chrome.google.com/webstore/detail/wave-extensions-gallery/hkdjllpgkkjjcmifpcnbpgjopbcpcnfm/support)
- A late Apache wiki brief ("A Wavy Future") listed goals for a rewrite, including OT data structures, undo, search, federation with SSL validation, rich text, and attachments, and discussed Go as the language — [Apache wiki](https://cwiki-test.apache.org/confluence/x/upe8Aw)

**Summary matrix (from the sources above)**

| Feature | Google hosted | Wave in a Box |
|---|---|---|
| Live co-editing, inline replies, blip threads | Yes | Yes |
| Inbox + search | Yes (rich, live) | Yes (simple index over accessible waves) |
| Folders / saved searches | Yes | No source found |
| Playback / restore | Yes | No source found (believed absent) |
| Attachments | Yes, with thumbnails/gallery | Yes, non-federated |
| Gadgets | Yes | Yes (via Shindig) |
| Robots API (passive/active) | Yes | Yes, "most" functionality |
| Data API | Yes | Announced as supported |
| Embed API | Yes | No |
| Spelly / Linky / Rosy | Yes (agents/robots) | No / probably no / no source |
| Read-only roles, groups, public group | Yes | No (boolean access) |
| Email notifications, templates, PDF export | Yes | No source found |
| Federation | Opened Oct 2009, limited | Yes (XMPP-based) |
| Auth | Google Accounts | Basic, delegable |

### Inferences
- WIAB is a sound reference for the data model, OT, federation, robot proxying, and gadget hosting, but not for the product layer (inbox management, roles, notifications, playback UI, linguistic agents); those must be rebuilt from Google's public descriptions.
- The absence of a defined client-server protocol in WIAB means a Rust rebuild has no compatibility obligation there and can design its own.

### Gaps
- No fetched source states directly whether WIAB's client had playback, folders, tags, or private replies. My recollection is that playback and restore were not in the WIAB client, but this is unverified; check the `incubator-retired-wave` repository.
- Walkaround page content comes from a search snippet; the archive page itself did not render.
- Which Data API and OAuth pieces actually worked in WIAB was not specified in the sources fetched.

---

## 6. Reception, reasons for failure, end of development, and shutdown

### Takeaway
Reviewers praised the technology (live editing, playback, extensibility) but repeatedly asked what Wave was for; the consistent failure causes named are a confusing interface, slowness and instability, no notifications early on, invite-only rollout breaking network effects, no bridge to email, and no integration with Gmail/Apps. Google ended development on 4 Aug 2010, made waves read-only on 31 Jan 2012, and shut the service on 30 Apr 2012, leaving PDF export, Walkaround import, and Apache Wave.

### Cited Findings

**Strengths reported**
- Developers gave the 2009 demo a standing response; Google later cited live typing, desktop drag-and-drop, and playback in a browser as the high bar it set — [Google official blog, 4 Aug 2010](https://googleblog.blogspot.ca/2010/08/update-on-google-wave.html)
- Playback and the robots/gadgets extension model were singled out as the most interesting parts of the developer preview — [eWeek, 9 Aug 2009](https://www.eweek.com/enterprise-apps/review-google-wave-doesn-t-make-much-of-a-wave-yet/); [Dark Reading review](https://darkreading.com/cyber-risk/review-google-wave-an-experimental-ride)
- Users reported it worked well for small-team planning and document drafting, replacing IM, email, and early drafts (HN, Oct 2011; Slashdot, Aug 2010) — [Hacker News](https://news.ycombinator.com/item?id=3101201); [Slashdot](https://tech.slashdot.org/story/10/08/05/1337254/why-wave-failed)
- Google noted it was strong for developing content in small groups — [Google Cloud blog](https://cloud.googleblog.com/search/label/Google%20Wave?m=0)
- Demand signal: invitations sold on eBay for about $70 (Sep 2009); a "Save Google Wave" site gathered over 49,000 supporters after the cancellation — [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)

**Weaknesses and failure causes**
- Unclear purpose: after a week of use, TechRadar's main question was what Wave was for; it improved only once about ten colleagues had accounts — [TechRadar, 2009](https://www.techradar.com/news/internet/hands-on-google-wave-review-642324)
- Everyone defined Wave differently, an early sign the concept was too far from convention (Lombardi) — [UX Magazine](https://uxmag.com/articles/book-excerpt-why-we-fail)
- Empty-screen problem: new users met a large blank interface with no guidance on use — [ITPro](https://www.itpro.com/626143/what-went-wrong-with-google-wave/3)
- Invite-only preview destroyed network value; no update notifications; too slow for real chat with erratic latency; no way to remove a participant (2009) — [TechCrunch guest post](https://techcrunch.com/?p=120038)
- Nobody checked Wave regularly, so messages went unseen until email notifications arrived; TidBITS called the then-current version too flawed to be useful (11 Mar 2010) — [TidBITS](https://tidbits.com/2010/03/11/why-google-wave-needs-a-major-overhaul/)
- Instability: the dev preview crashed often enough that its crash message became notorious (6 Aug 2009); Lars Rasmussen opened a press demo warning that indexers had failed — [Engadget via AOL](https://www.aol.com/news/2009-08-06-google-wave-dev-preview-hands-on-and-impressions.html); [eWeek](https://www.eweek.com/search-engines/google-wave-promising-but-still-buggy/)
- Wave developer Dan Peterson acknowledged at OSCON (Jul 2010) that early versions were slow and crash-prone — [Computerworld Australia, 5 Aug 2010](https://www2.computerworld.com.au/article/print/355872/google_drops_google_wave/)
- Large waves rendered slowly (user reports) — [Slashdot, 5 Aug 2010](https://tech.slashdot.org/story/10/08/05/1337254/why-wave-failed)
- Missing forum-style tools: no pruning/grafting of threads (only copy a message to a new wave); no migration path from existing email — [Dark Reading review](https://darkreading.com/cyber-risk/review-google-wave-an-experimental-ride)
- Separate inbox from Gmail; users wanted mail visible inside Wave — [Slashdot](https://tech.slashdot.org/story/10/08/05/1337254/why-wave-failed); [Slashdot](https://tech.slashdot.org/story/10/08/04/2129201/google-kills-wave-development)
- eWeek's ten reasons (5 Aug 2010) include: weak developer uptake despite open source, almost no marketing, hype-driven crash, and no integration with Google Apps — [eWeek](https://www.eweek.com/de/cloud/google-waves-failure-10-reasons-why/)
- InfoWorld: too complicated, with quirks to master before any work got done (5 Aug 2010) — [InfoWorld](https://www.infoworld.com/article/2625908/why-google-wave-failed--too-complicated--no-fun.html)
- Forrester: Google already sold Gmail, Talk, and Docs, which together covered much of what Wave bundled — [Forrester, Aug 2010](https://www.forrester.com/blogs/10-08-05-google_ends_wave_what_lessons_collaboration_tech_product_managers_and_marketers_can_learn/)
- Ars Technica post-mortem (5 Aug 2010) as summarised by Jamey Sharp (16 Feb 2018): slow JavaScript-heavy app, confusing multi-document interface, protocol too complex so few implementations, no interoperability with email or chat, invitation-only accounts; Sharp's conclusion is that Wave assumed everyone would switch at once — [Jamey Sharp](https://jamey.thesharps.us/2018/02/16/how-not-to-replace-email/)
- Engineer account (Joseph Gentle, HN, 12 Oct 2011): roughly 1M lines of Java required a large, expensive team that still moved too slowly; advice: keep the codebase small, keep the team to a few engineers, integrate with email from day one, talk to users early, do not optimise for scale before knowing the product, do not reinvent the scrollbar — [Hacker News](https://news.ycombinator.com/item?id=3101201)
- Developer adoption: about 27,000 active developer accounts by Sep 2009 (secondary source, unverified) — [Taskade blog](https://www.taskade.com/blog/?p=937)
- Gizmodo (27 May 2019) criticised merging all communication forms into one crowded space — [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)

**End of development and shutdown**
- 4 Aug 2010: Urs Hölzle announced Wave "has not seen the user adoption we would have liked"; standalone development stopped; site maintained at least to end of 2010; technology to be reused; core code and protocols already open source — [Google official blog](https://googleblog.blogspot.ca/2010/08/update-on-google-wave.html); [text mirrored on ANU Link list](https://mailman.anu.edu.au/pipermail/link/2010-August/021135.html)
- Google promised tools for users to "liberate" their content — [Computerworld Australia](https://www2.computerworld.com.au/article/print/355872/google_drops_google_wave/)
- 22 Nov 2011: dates announced; 31 Jan 2012 all waves read-only; 30 Apr 2012 service off — [Google Wave blog text](https://code.google.com/apis/wave/guide.html)
- Read-only stage: no creating or editing; read-state not saved; robots that write stop working; PDF export of individual waves remains; Walkaround's experimental importer works until shutdown — [Google Help](https://support.google.com/answer/1083134?hl=en); [Habr copy of the email](https://habr.com/en/articles/133295)
- Apache Wave named by Google as the continuation path — [GMA News](https://www.gmanetwork.com/news/scitech/technology/252369/google-wave-now-read-only-shuts-down-april-30/story)

### Inferences
- The failure causes map to concrete rebuild requirements: email interoperability and notification from day one, a single obvious starting use case, fast rendering of long waves, simple onboarding, and open sign-up.
- Complexity of the federation protocol limited third-party implementations; a rebuild should weigh a simpler or existing federation approach.

### Gaps
- The Ars Technica article "Google Wave: why we didn't use it" was not fetched directly; its points are relayed through Sharp's 2018 post.
- No first-hand post-mortem from Lars Rasmussen was found; a low-quality source says he left for Facebook later in 2010 — [MakeTechEasier](https://maketecheasier.com/?p=860958) (unverified).
- No hard user numbers (active users at peak) were found.

---

## 7. How Wave's ideas carried forward

### Takeaway
The documented lineage is technical rather than product-level: live character-level co-editing moved into Google Docs and drag-and-drop attachments into Gmail, enterprise vendors (Novell, SAP) federated with Wave, and the open-source line continued through Apache Wave, Walkaround, Kune, Rizzoma, and SwellRT. Claims linking Wave to Google+ or Slack-style threading are commentary rather than documented fact.

### Cited Findings
- By Aug 2010 character-by-character collaboration was in Google Docs and drag-and-drop attachment in Gmail — [No Jitter, 9 Aug 2010](https://www.nojitter.com/infrastructure/tide-turns-on-google-wave)
- Google said it would extend Wave technology to other Google projects — [Google official blog, 4 Aug 2010](https://googleblog.blogspot.ca/2010/08/update-on-google-wave.html)
- Press speculated Wave ideas would surface in Google's rumoured social product "Google Me" (later Google+) — [Discover, Aug 2010](https://www.discovermagazine.com/4-reasons-why-folks-didnt-like-google-wave-38434)
- Novell built a prototype federating Novell Pulse (later Vibe) with Google Wave; in May 2010 SAP showed a StreamWork prototype federating with both Pulse and Wave — [Apache proposal](https://cwiki.apache.org/confluence/spaces/INCUBATOR/pages/110694471/WaveProposal)
- SAP StreamWork and Novell Pulse were demoed at I/O 2010; SAP also built the "Gravity" modelling prototype (Oct 2009) — [Google Developers Blog](https://developers.googleblog.com/2010/06/google-wave-at-io-learn-new-apis-build.html); [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)
- Four companies were contracted by the US Navy to evaluate wave technology for shipboard use — [Apache proposal](https://cwiki.apache.org/confluence/spaces/INCUBATOR/pages/110694471/WaveProposal)
- Novell's Ian Roughley was an initial Apache Wave committer — [Apache proposal](https://cwiki.apache.org/confluence/spaces/INCUBATOR/pages/110694471/WaveProposal)
- Etherpad link: Etherpad co-founder Aaron Iba joined Google to work on Wave (vendor blog, updated Oct 2026) — [Taskade](https://www.taskade.com/blog/google-wave-lessons.md)
- The same vendor blog claims Wave's OT "went on to power" Google Docs, Etherpad, and ShareJS — [Taskade](https://www.taskade.com/blog/google-wave-lessons.md). Treat with caution: this is a marketing post, and Etherpad predates its team joining Google.
- SwellRT forked Apache Wave into a backend-as-a-service for collaborative apps — [Jamey Sharp](https://jamey.thesharps.us/2018/02/16/how-not-to-replace-email/); [Wikipedia](https://en.wikipedia.org/wiki/Google_Wave)
- 2018 retrospective: no single current tool spans Wave's range; people switch among chat, email, Docs, and wikis; the lesson is to interoperate with existing tools and expect slow adoption — [Jamey Sharp](https://jamey.thesharps.us/2018/02/16/how-not-to-replace-email/)
- Later commentary likens Wave to a more real-time Google Docs with the comments pane blended in, and contrasts it with Slack — [HN discussion mirror](https://hn.svelte.dev/item/44298081)

### Inferences
- Joseph Gentle, quoted in section 6, later wrote ShareJS; the Wave-to-ShareJS lineage is through people and ideas rather than shared code. This matches the Taskade claim only loosely.
- For a rebuild, the durable ideas are the OT (or modern CRDT) document model, inline threaded discussion inside a shared document, per-blip read state, and robots as first-class participants; the product ideas that did not survive are the unified inbox replacing email and XMPP federation.

### Gaps
- No reliable source was found tying Slack's threading or Google+ features directly to Wave.
- Details of Novell Vibe's and SAP StreamWork's shipped (as opposed to prototype) federation support were not found.
- Whether Google Docs' 2010 editor reused Wave code or only the approach is not established by the sources fetched.
