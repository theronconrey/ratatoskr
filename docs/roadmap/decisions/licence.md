# Project licence

Status: decided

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

**2026-12-17, provisional: Apache-2.0.** The owner did not choose between the
options. Asked for a decision, they said: "go ahead and override for now, we
need to move, before we release we'll clean up." Work therefore proceeds on
the recommendation above.

This is not the owner's sign-off. Goal R.1 in the release-readiness
milestone holds that: the owner confirms or changes the choice, this file is
marked `Status: decided`, and the follow-up steps are done then.

Until then the repository carries no `LICENSE` file and no `license` field in
`Cargo.toml`, and it must not be published or released. Do not add
dependencies under AGPL or another copyleft licence while this is provisional.

**2026-12-31, decided: Apache-2.0.** Asked which licence the public repository
should carry, with Apache-2.0, AGPL-3.0 and MIT OR Apache-2.0 before them, the
owner chose Apache-2.0: anyone may use, change and sell it, must keep the
notices, and is given the contributors' patent rights. The repository now
carries the licence text in `LICENSE`, the crates declare it, and
`THIRD-PARTY-NOTICES.txt` holds the licences of everything built into the
binary.

The rule on dependencies stays: permissive licences only. `imbl` and
`imbl-sized-chunks`, which come with Loro under the MPL-2.0, are the one
exception, and are named in the notices with where their source is.
