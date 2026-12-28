# What deleting a blip does to its replies

Status: decided

Owner decision, needed by goal G1.3m. Sources are in section 2 of
[`docs/research/design_reference_for_four_gaps.md`](../../research/design_reference_for_four_gaps.md).

## Why it needs deciding

Wave's specification and Wave's open-source code disagree, so "do what Wave
did" does not settle it. The rule decides whether one participant can remove
what others wrote in reply.

## Options

| Option | What happens | For | Against |
|---|---|---|---|
| **Wave's specification** | Inline threads under the blip are deleted with it. If the blip has other replies, it stays as an empty placeholder marked deleted and the replies remain; otherwise it is removed. A thread left empty is removed. | Deleting a blip does not delete other people's replies. | Deleted placeholders stay visible in the conversation. A reply made at the same moment as a deletion survives only if the placeholder remains. |
| **Wave's code** | Every reply thread under the blip is deleted with it, inline or not. | Simple, and the conversation has no placeholders. | One participant can remove a whole branch of other people's replies by deleting the blip above it. |

In both, the deletion is recorded in the change log, so playback still shows
what was there.

## Recommendation

Wave's specification: keep the replies and leave a placeholder.

## Decision

**2026-12-26, decided by the owner: Wave's specification.**

Deleting a blip deletes the inline threads under it. If the blip has other
replies, it stays as an empty placeholder marked deleted and those replies
remain; otherwise it is removed. A thread left empty is removed.

The owner was shown both options with this one recommended, described as
keeping other people's replies and leaving a deleted placeholder, and
answered: "2. Agreed".

Goal G1.3m builds this. As built on 2026-12-28, the rule is read this way
where the specification leaves room:

- An inline thread is one that was given an anchor, whether or not the
  anchor still points into the text.
- A deleted placeholder is removed once its last reply is deleted.
- A deleted placeholder reads as empty whatever its text holds, cannot be
  edited or replied to, and its remaining threads can still be continued.
- A reply made to a blip at the same moment as its deletion survives if the
  blip stays as a placeholder and is lost if the blip is removed. A blip
  added to a thread at the moment the thread is emptied is lost with it.

**2026-12-28, confirmed by the owner.** With G1.3m built, the owner was
shown the rule as built (the three points of the decision above, with the
placeholder removed once its last reply is deleted) and the consequence for
a reply made at the same moment as a deletion, was asked to confirm it, and
answered: "confirmed".
