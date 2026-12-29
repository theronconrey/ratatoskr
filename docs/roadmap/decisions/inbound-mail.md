# How mail gets into the server

Status: proposed

Owner decision, needed by goal G1.9c.

## Why it needs deciding

For a reply from an email participant to become a blip (G1.9d), the reply
has to reach the server. How it does decides what the operator must set up,
what the server is exposed to, and whether a password for someone else's
service is kept on the host.

## Options

- **An SMTP listener of its own.** The domain's MX record points at `toskr`,
  which takes mail for its reply addresses and refuses the rest. Nothing
  else to install, which is how Hula was run. The server is then open to
  mail from the whole internet and has to hold its own against it: size
  limits, connection limits, and TLS on the listener.
- **Handed over by a mail server the operator already runs.** Postfix or the
  like receives the mail and passes messages for the reply addresses on
  (LMTP or a pipe). `toskr` is not exposed to internet mail, and the mail
  server's own filtering applies. More to set up, and a second program to
  keep running.
- **Fetched from a mailbox over IMAP.** Works with any mail provider and
  needs no MX change. Slower, since the mailbox is polled, and the host
  keeps that mailbox's password.

## Recommendation

From the implementer, for the owner to accept or change: **an SMTP listener
of its own**, bound to a port the operator chooses, with the hand-over from
another mail server left possible later because both end in the same
"a message arrived for this address" step.

## Decision

Not yet made.
