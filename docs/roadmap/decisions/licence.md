# Project licence

Status: proposed

Owner decision, needed by goal G0.4. Nothing here is legal advice.

## Why it must be decided first

The licence decides how much existing mail-server code can be reused, and it
is hard to reverse once outside contributions arrive.

## Options

| Option | What it allows | What it costs |
|---|---|---|
| **Apache-2.0** | Matches Apache Wave's licence and the Stalwart building-block crates (`mail-parser`, `mail-builder`, `mail-auth`, `mail-send`, `smtp-proto`, `calcard`). Others can embed Ratatoskr freely. A permissive project can still adopt AGPL code later by relicensing the combined work. | SMTP, IMAP and scheduling session logic must be written in this project. `sieve-rs` (AGPL) cannot be linked. |
| **AGPL-3.0** | The Stalwart mail server itself can be built on, which saves writing the mail session logic. Changes made by anyone hosting the server must be published. | Every dependant is bound by AGPL. Moving to a permissive licence later needs every contributor's agreement. |
| **MIT OR Apache-2.0** | The Rust ecosystem's usual dual licence; the same reuse position as Apache-2.0. | The same as Apache-2.0. |

## Recommendation

Apache-2.0. The first milestone only sends notification mail and receives
replies, which the permissive crates cover, so nothing is lost yet by not
building on Stalwart, and the option to adopt AGPL code later stays open.

## Decision

Not yet made.

When it is made: record the choice and date here, change the status line to
`Status: decided`, add the `LICENSE` file, set `license` under
`[workspace.package]` in `Cargo.toml`, and have the owner attest G0.4's
`owner` check.
