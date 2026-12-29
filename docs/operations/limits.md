# Limits

Ratatoskr limits what one account, connection or address can make it do.
This page is for whoever runs the server: what each limit is, what happens
at it, and how to change it.

| Limit | Counted for | Unless you say otherwise | Option of `toskr serve` |
|---|---|---|---|
| Failed sign-in attempts | one address | 10 in 15 minutes | `--sign-in-attempts N` |
| Failed sign-in attempts | one account | 50 in 15 minutes | `--account-sign-in-attempts N` |
| The time both are counted over | | 15 minutes | `--sign-in-window MINUTES` |
| Requests | one connection | 300 a minute | `--requests-per-minute N` |
| Requests | one account, all its connections together | 4 times the above | the same |
| Mail | one recipient | 100 in 24 hours | `--mail-per-day N` |

For example:

```bash
toskr serve --store toskr.sqlite --domain example.org \
  --trusted-proxy 127.0.0.1 --sign-in-attempts 5 --requests-per-minute 120
```

A change takes effect when the server is started again. A limit cannot be
turned off, only set high: up to 100000, and the window up to a day.

The limits on sign-in attempts and requests allow their number at once, and
then one more at a time, evenly: with 10 in 15 minutes, one more every 90
seconds. Being refused does not make the wait longer. Their counts are in
memory only, so restarting the server clears them.

## Behind a reverse proxy

The server speaks plain HTTP and is meant to stand behind something that
speaks TLS. Every connection then comes from the proxy, so **name the
proxy**, by the address it connects from:

```bash
toskr serve ... --trusted-proxy 127.0.0.1
```

The server then takes each client's address from the last entry of the
`X-Forwarded-For` header. The proxy must add the address it was reached from
to that header. Caddy and Apache's `mod_proxy` do so by themselves; nginx
needs

```
proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
```

With a proxy that does not add it, a client can write the header itself and
claim any address.

If you do not name the proxy, everyone counts as one address, and ten wrong
passwords from anyone keep everyone from signing in for a time. The server
says so when it starts on a local address without the option. The header is
not believed from any address but the one you name.

An IPv6 address is counted by its network, the first 64 bits, since one
customer usually has all of that.

## Sign-in attempts

Only attempts that fail count. At a limit the password is not checked at
all, so the right one is refused too, with `rate-limited` and the time to
wait. People who are signed in stay signed in.

A limit for each account means that someone who knows your address can use it
up, by guessing on purpose. What was chosen, and what it costs:

- The limit for an address is lower than the one for an account, so it takes
  several addresses (five, as set here) to use up an account's.
- An account can always be signed in to from an address it was signed in to
  from in the last 30 days, held only to that address's own limit. So an
  attack does not shut its owner out of the places they usually are.
- What remains: while an attack with several addresses goes on, the owner
  may be unable to sign in **from somewhere new**, or from anywhere if the
  server has been restarted since they last did. And whoever shares an
  address with you, behind one office router say, can use up its attempts.
- Without a limit for each account, someone with many addresses could guess
  at one account as fast as the server can check. That was judged worse.
  To lean the other way, raise `--account-sign-in-attempts`.

Attempts on addresses that are not accounts count the same way, so being
refused does not tell anyone which accounts exist.

Passwords are checked away from the thread that serves the waves, one at a
time for each processor but one (and at least one at a time). Attempts
beyond that wait their turn.

## Requests

Once someone is signed in, everything their client asks for counts:
opening a wave, searching, each step of the history, the list of waves,
changing who takes part, contacts and settings. Closing a wave does not.
A request over the limit is not carried out and is answered with
`rate-limited` and the time to wait. The connection stays open.

Signing in counts as one request of the account's. An account that has used
all of its requests cannot sign in again until it has some.

What people write, and where their cursor is, are not requests and are not
limited yet.

## Mail

No more than 100 notification mails are handed over for one recipient in any
24 hours, whichever accounts they are for. The rest are **not sent**, then or
later, and their content is not kept. They are counted:

```bash
toskr mail status --store toskr.sqlite --domain example.org
```

```
toskr: mail queue: 0 waiting, 104 sent, 0 given up, 3 withheld by the daily limit
```

The mail is counted when it is sent, not when it is made, so when a relay
comes back after some days, one recipient still gets no more than a day's
worth.

The cost is that the reader is not told by mail about what a withheld mail
held: the server counts them as told, and someone told as things happen gets
no other mail about that wave until they have been back to it. The waves themselves show it as unread
as always. Someone who shares waves with a reader could use up their mail by
writing in many waves. If a reader comes near the limit, hourly or daily mail
puts everything in one.

This limit is kept in the store, so restarting does not clear it.
