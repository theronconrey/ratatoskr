# What the search index is built on

Status: decided

Owner decision, needed by goal G1.7.

## Why it needed deciding

G1.7 needs an index of wave text that can be deleted and rebuilt from the
store. `docs/foundations.md` suggested tantivy. When G1.7 started, the server
already had SQLite compiled in, and the SQLite it bundles includes the FTS5
full-text index, so there was a second option that adds nothing to the build.

## Options

- **SQLite full-text (FTS5), in a file of its own.** No new dependencies.
  Words, prefixes for search as you type, case and accents folded, ranking
  by BM25. Because it is SQLite, who may see a hit can be asked of the
  store's participant list in the same query. Weak for languages written
  without spaces between words.
- **tantivy** (MIT). A dedicated search library with better ranking and
  language handling. Several dozen more crates, longer builds, and a
  directory of index files in a format of its own. Access would be filtered
  after the search or copied into the index.

## Decision

**2026-12-28, decided by the owner**, choosing the recommended option:
**SQLite full-text search, in its own file beside the store.**

**2026-12-29, confirmed by the owner**: asked whether this file states
their decision correctly, they confirmed it as written.

## Consequences

- The index is `<store file>.search`. It holds wave titles and the text of
  blips in conversations, and nothing that is not in the store. It can be
  deleted while the server is stopped; `toskr search rebuild`, or starting
  the server, builds it again.
- Access is not kept in the index. Each search asks the store who takes
  part, conversation by conversation.
- The index can be replaced by another engine later without touching the
  store, since it is rebuilt from it. Text in Chinese, Japanese, Korean or
  Thai is indexed a run at a time, not a word at a time, so search in those
  languages is poor until that is addressed.
