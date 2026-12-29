# Who may read a wave's history, and who runs the playback check

Status: decided

Owner decision, needed by goal G1.6.

## Why it needed deciding

Playback serves a wavelet as it stood at any earlier position of its change
log. Someone added to a wave part of the way through can already read its
current text, which includes what was written before they came. Whether they
may also step back through the changes made before they were added is a
question about privacy, not about code.

G1.6 also has a manual check, `slider`: in a browser, the playback control
steps through at least three earlier states of a wave and returns to the
current one.

## Options

History for a participant added later:

- **All of it, as in Wave.** Any current participant reads the whole
  history. Simple to explain, and what Wave did.
- **Only since they joined.** Positions before a participant was added are
  refused to them. Stricter, but they still see the current text, and text
  that was written and then deleted before they came would be the only
  thing kept from them.

## Decision

**2026-12-28, decided by the owner**, choosing the recommended option of each
question put to them:

1. **History: all of it, as in Wave.** Whoever may open a wavelet now may
   read every position of its history. Nobody else may read any of it, and a
   participant who has been removed may no longer read what they once could.
   A participant's own data wavelet is theirs alone, history included.
2. **The slider check** is run by the implementer with a driven headless
   Chrome and recorded as the implementer's evidence; the owner can repeat
   it.

**2026-12-29, confirmed by the owner**: asked whether this file states
their decision correctly, they confirmed it as written.

## Consequences

- Text that was written and later deleted, or changed, stays readable in
  playback to everyone who is a participant now, including people added
  after it was gone. Removing content from the log is a separate question,
  already in the backlog.
- The rule is the one for opening a wavelet, asked of the store on every
  request, so there is one place where access to a wavelet is decided.
