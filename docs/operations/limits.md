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
| Updates: what people write, and where their cursors are | one connection | 1200 a minute | `--updates-per-minute N` |
| Updates | one account, all its connections together | 4 times the above | the same |
| Connections at a time | one address | 200 | `--connections-per-address N` |
| Time to sign in | one connection | 30 seconds | `--sign-in-time SECONDS` |
| Mail | one recipient | 100 in 24 hours | `--mail-per-day N` |

For example:

```bash
toskr serve --store toskr.sqlite --domain example.org \
  --trusted-proxy 127.0.0.1 --sign-in-attempts 5 --requests-per-minute 120
```

A change takes effect when the server is started again. A limit cannot be
turned off, only set high: up to 100000, the window up to a day, and the time
to sign in up to an hour.

The limits on sign-in attempts, requests and updates allow their number at once, and
then one more at a time, evenly: with 10 in 15 minutes, one more every 90
seconds. Being refused does not make the wait longer. Their counts are in
memory only, as is that of connections, so restarting the server clears them.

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
needs this, beside the settings for WebSocket:

```
proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
```

With a proxy that does not add it, a client can write the header itself and
claim any address.

If you do not name the proxy, everyone counts as one address, and ten wrong
passwords from anyone keep everyone from signing in for a time, and 200
connections are all there can be. The server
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
beyond that wait their turn, except those already over a limit, which are
refused at once.

## Requests

Once someone is signed in, everything their client asks for counts:
opening a wave, searching, each step of the history, the list of waves,
changing who takes part, contacts and settings. Closing a wave does not.
A request over the limit is not carried out and is answered with
`rate-limited` and the time to wait. The connection stays open.

A request that is slow to answer counts for more. Opening a wave, reading its
history or unread messages, and searching use one more of the account's
requests for every 20 ms they take, so a few costly ones cannot hold up
everybody else any more than many cheap ones can. The list of waves is
limited in another way: the unread counts in it are worked out again only
for waves that have changed, and at most a tenth of the time goes into that
for one account, after the first second. A wave whose turn has not come is
listed with the count it had, and one never counted yet as if it had nothing
unread, until a later listing gets to it.

Signing in counts as one request of the account's. An account that has used
all of its requests cannot sign in again until it has some.

## Updates

An update is what the web client sends when something is written. While
someone types, it sends one for each key, or fewer if the server is slower to
answer than they are to type; where the cursor is goes separately, and only
at a pause. Measured in Chrome, fast typing (ten keys a second) sends 10 a
second, slower typing up to 13 with the cursor, and a key held down 30. The
limit is 20 a second, after the first 1200, so typing does not reach it.

**An update over the limit is not refused but waits its turn.** The server
reads nothing more from that connection until then, so what is sent meanwhile
stays with the sender and not in the server's memory. Nothing that was written
is lost, and the web client puts everything written while it waits into its
next update. To the writer it looks like a slow connection: others see the
text later. Their own requests on that connection wait as well.

A long update counts as several, one for every 4096 bytes, so that a few very
large ones do not get round the limit. With the limits as set here one
account can add at most about 19 MB a minute to the store once it has used up
its first 4800 updates (about 19 MB more). That is bounded, but it is not
small: nothing limits how much an account may keep in all.

Where a cursor is counts with the updates, and is simply dropped when there
have been too many: others see that cursor in its old place until it next
moves.

## Connections

The web client has one connection for each tab. 200 for one address leaves
room for an office of fifty to a hundred people behind one router. One more is
refused with HTTP status 429 before it costs the server anything much, and the
web client says that it could not connect, or, if it was connected before,
goes on trying. A connection counts until it ends, however it ends.

What it costs: someone who shares an address with you can use up its
connections and keep you from connecting. They need an account to do so for
long, since a connection that is not signed in after 30 seconds is closed. If
more people than that share an address, raise it.

Every 45 seconds the server asks each connection whether it is still there,
which browsers answer by themselves, and closes one that has not answered by
the next time. One that takes nothing it is sent for two minutes is closed
too. So a computer that went away without a word does not count for long.

The limit is on live connections to `/ws`. How many addresses may connect, and
connections that never send a whole HTTP request, are for the reverse proxy to
limit.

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
