# Sending notification mail

Ratatoskr can tell people by email about changes to their waves. This page
is for whoever runs the server: what to set up, how to check it works, and
how to record the check that goal G1.8 needs.

**In 0.1.0 this has not been tried with a real mail provider.** It is tested
against a mail server of the tests' own, and its signatures against an
independent verifier. Send yourself a mail, and look at how it was received,
before you count on it.

## What you need

- **A domain you control the DNS of.** The mail is signed for the domain of
  the address it comes from.
- **A mail relay** that will accept mail from this server for that domain:
  a Postfix on the same machine, or your mail provider's submission
  server. Ratatoskr hands mail to the relay; it does not look up each
  recipient's mail server itself.
- **`openssl`**, to make the signing key.

## Set up

1. Make a signing key. Keep it readable only by the server's user.

   ```bash
   openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out dkim.pem
   chmod 600 dkim.pem
   ```

2. Print the DNS record that publishes its public half, and add it to the
   domain as a TXT record. `toskr` here is the selector: any name you like,
   the same in every command.

   ```bash
   toskr mail dns --domain example.org --dkim-key dkim.pem --dkim-selector toskr
   ```

   Check it has arrived before going on:

   ```bash
   dig +short TXT toskr._domainkey.example.org
   ```

3. If the relay is not on this machine, the domain's SPF record must allow
   the relay to send for it, and a DMARC record is worth having. Your mail
   provider's instructions cover both. With a provider's submission server
   this is usually already so.

4. Start the server with the mail options. A relay on this machine:

   ```bash
   toskr serve --store toskr.sqlite --domain example.org \
     --mail-relay smtp://127.0.0.1:25 \
     --mail-from notifications@example.org \
     --dkim-key dkim.pem --dkim-selector toskr \
     --public-url https://waves.example.org
   ```

   A provider's submission server, with the user name and password in the
   environment so that they are not on the command line:

   ```bash
   TOSKR_MAIL_USER=... TOSKR_MAIL_PASSWORD=... \
   toskr serve --store toskr.sqlite --domain example.org \
     --mail-relay smtp+starttls://smtp.provider.example:587 \
     --mail-from notifications@example.org \
     --dkim-key dkim.pem --dkim-selector toskr \
     --public-url https://waves.example.org
   ```

   A password is only ever sent over TLS: with `smtp://` it is refused.

5. Say where each person's mail goes. People choose for themselves, in the
   web client, when to be told. Where is set here, so that nobody can make
   the server send mail to an address of their choosing.

   ```bash
   toskr account email --store toskr.sqlite --domain example.org \
     ada@example.org ada@her-own-mail.example
   ```

## What people will see

Under **Notifications** in the web client each person chooses never, as
they happen, at most once an hour, or at most once a day.

- **As they happen** means once the wave has been quiet for a minute, so
  the mail does not carry half a sentence, or after five minutes if it is
  never quiet that long. After one mail about a wave there is no other
  until they have been back to it: opened it, or marked something in it
  read.
- **Hourly** and **daily** put everything in one mail.
- Nobody is mailed about their own change, a wave they have open, or
  anything they may not read.

The mail quotes the start of each changed message. Wave content therefore
leaves the server in notification mail.

## Checking the queue

```bash
toskr mail status --store toskr.sqlite --domain example.org
```

Mail the relay does not take is tried again at growing intervals for about
two days, then given up. The server's log says why each attempt failed.

A mail is given up at once only when the relay refuses its recipient or
the message itself. A refusal before that, at the greeting, at sign-in or
of the sender, is taken to be about how this server is set up (a missing
password, say), so the mail is kept and tried again once that is put right.
An attempt that has not finished in three minutes is ended and counts as a
failed try.

At most 100 mails go to one recipient in 24 hours. The rest are not sent
and are counted as withheld. [`limits.md`](limits.md) says more, and how to
change it.

## The delivery check for G1.8

G1.8's last check, `delivered`, is that a notification reached a real
mailbox on another provider and that provider counted the signature as
valid. It cannot be done without a real domain, so it is done by hand:

1. Set up as above, with your own address at another provider (Gmail,
   Fastmail, Outlook or the like) as one account's mail address.
2. Sign in as that account, choose **As they happen**, and close the wave.
3. Sign in as a second account, add the first to a wave and write
   something. Wait two minutes.
4. In the mailbox, open the message's original source (in Gmail, "Show
   original"). Find the `Authentication-Results` header. It should say
   `dkim=pass` with `header.d=` your domain.
5. Record it, with addresses left out:

   ```bash
   python3 scripts/gate.py attest G1.8 delivered --by "<your name>" --evidence \
     "Received at <time, with zone> in a mailbox at <provider>. \
      Authentication-Results there: dkim=pass header.d=<domain> \
      header.s=<selector>; spf=<result>; dmarc=<result>. \
      Sent by toskr at commit <commit> through <kind of relay>."
   GATE_ACTOR="<your name>" python3 scripts/gate.py close G1.8
   ```

If the provider says `dkim=fail` or `dkim=neutral`, the usual causes are
the DNS record not yet published or cut short, a selector that differs
between the record and the command, or a relay that rewrites the message
body. `dkim=none` means the signature header did not arrive: check the
relay is not stripping it.
