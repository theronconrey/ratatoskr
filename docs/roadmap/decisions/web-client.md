# How the web client runs the document engine and edits text

Status: decided

Owner decision, needed by goal G1.5.

## Why it needed deciding

The browser has to hold a replica of each open wavelet's document and merge
changes as the server does, so it needs the same engine, Loro. And "rich
text" needed an editor. `docs/foundations.md` had suggested a small
TypeScript bundle with ProseMirror and Loro's ProseMirror binding. Two facts
found when G1.5 started made that worth a decision:

- Loro's ProseMirror binding (`loro-prosemirror` 0.4.4) stores each editor's
  content in a structure of its own inside the document, not in a Loro text.
  Blips, inline anchors, read state and deletion were built in G1.2 to G1.3m
  on a Loro text for each blip.
- This repository's own model could be compiled to WebAssembly for the
  browser, but that needs a WebAssembly target in every build, and could not
  be tried: the build host cannot reach the Rust toolchain downloads.

## Decision

**2026-12-28, decided by the owner**, choosing the recommended option of each
question put to them:

1. **Engine in the browser: Loro's npm package.** The published WebAssembly
   build of `loro-crdt` 1.21.3 (MIT) is vendored into the repository and
   served from the binary. The conversation's rules (threads, deletion, read
   positions, reading malformed content) are written a second time in
   JavaScript and must be kept in step with `toskr-wave`.
2. **Editor: Loro rich text and a small editor of our own.** Blip text stays
   a Loro text and gains formatting marks (bold, italic, link). The server
   keeps reading blip text directly.
3. **The two-browsers check** is run by the implementer with two headless
   Chrome sessions and recorded as the implementer's evidence; the owner can
   repeat it.

## Consequences

- No npm, bundler or TypeScript in the build: the client is plain JavaScript
  modules, and `cargo build` needs nothing new.
- A prebuilt WebAssembly file of about 2.5 MB is in the repository. Fedora's
  packaging rules prefer building from source; that is a question for
  release readiness.
- Two implementations of the conversation's rules exist. A test runs the
  client's model code under Node against a real server to hold them
  together.
- The editor starts with fewer features than ProseMirror: no lists or
  headings.
