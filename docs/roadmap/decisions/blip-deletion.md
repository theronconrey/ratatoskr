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

Goal G1.3m builds this. Its `owner` check is attested when that goal is
worked, quoting this decision.
