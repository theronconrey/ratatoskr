# Security

## Reporting a vulnerability

Please report it in private, through GitHub: open this repository's
**Security** tab and choose **Report a vulnerability**. Do not open a public
issue for it.

If that button is not there, open an issue that says only that you have a
vulnerability to report, with no detail, and you will be told where to send
it.

Say which version you used (`toskr --version`), what an attacker needs to
have, and what they gain. Steps that show it are the most useful part.

This is a small project in an early preview. There is no promised time for an
answer, and no bounty.

## What is supported

Only the newest version. While the project is in preview, fixes are made on
`main` and go into the next version.

## What to expect of this version

0.1.0 is for a private network and people you trust. These are known, and are
not vulnerabilities to report:

- It speaks plain HTTP. TLS is the work of a reverse proxy in front of it.
- Someone with an account can store as much as they like, over time, and can
  send changes that damage a conversation they take part in. They cannot
  read a wave they are not in, or write as someone else: if you find that
  they can, please do report it.
- How long a refused sign-in takes can tell which accounts exist.
- The test keys in `crates/toskr-mail/tests/fixtures` are made for the tests
  and sign nothing else.
