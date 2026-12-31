# Installing on Fedora Server 45

Ratatoskr runs as one container under systemd, by way of Podman's Quadlet.
Everything it keeps is in one directory of the host, `/var/lib/toskr`: its
configuration, its store and its search index. Back that directory up and you
have backed up the server.

These steps have been tried in the hosted build, which runs the image the way
the unit file does. They have not yet been run on a Fedora Server 45 host:
that is the check `fedora-host` of goal G1.10, and what goes wrong there
should be changed here.

To hand the install to an agent with a shell on the host, give it
[install-runbook-for-agents.md](install-runbook-for-agents.md), which has the
same steps with a check after each and says what it must be given.

## Before you start: the domain

`setup` takes the domain the server serves. It is the part after the `@` in
every account's address, it is written into every wave's history, and **it
cannot be changed afterwards**: a store opened under another domain is
refused. Choose the domain you mean to use for mail later, even while the
server is only reachable on a private network. It does not have to resolve to
anything yet.

## The image

The image is a private package in GitHub's registry,
`ghcr.io/theronconrey/ratatoskr`. It is built by hand from the repository's
Actions page (the workflow named Image), or with
`gh workflow run image.yml`. To pull it, the server needs a token of your
GitHub account with the `read:packages` scope and nothing else.

```
sudo podman login --authfile /etc/containers/toskr-auth.json ghcr.io -u theronconrey
sudo chmod 600 /etc/containers/toskr-auth.json
sudo podman pull --authfile /etc/containers/toskr-auth.json ghcr.io/theronconrey/ratatoskr:latest
```

`podman login` asks for the token as the password.

## Setup

One command writes the configuration. It refuses to overwrite one that is
there.

```
sudo mkdir -p /var/lib/toskr
sudo podman run --rm -v /var/lib/toskr:/data:Z,U ghcr.io/theronconrey/ratatoskr:latest \
    setup --domain example.org --dir /data --listen 0.0.0.0:8080
```

`--listen 0.0.0.0:8080` is the address inside the container; which address of
the host it is published on is the unit file's business. The configuration is
`/var/lib/toskr/toskr.conf`, one option of `toskr serve` to a line. Limits and,
later, the mail options go there.

## The first account

```
sudo podman run --rm -it -v /var/lib/toskr:/data:Z,U ghcr.io/theronconrey/ratatoskr:latest \
    account add --config /data/toskr.conf you@example.org "Your Name"
```

It reads the password as one line from the terminal. The address must be on
the server's domain. Run it again for each person.

## The unit

Copy `deploy/toskr.container` from the repository to
`/etc/containers/systemd/toskr.container`, then:

```
sudo systemctl daemon-reload
sudo systemctl start toskr
systemctl status toskr
```

Quadlet turns the file into `toskr.service`. Because the file has an
`[Install]` section, the service also starts at boot; there is no
`systemctl enable` to run. The server speaks plain HTTP on port 8080.

To reach it from other machines on a private network:

```
sudo firewall-cmd --permanent --add-port=8080/tcp
sudo firewall-cmd --reload
```

Then open `http://<the server's address>:8080/` and sign in.

Plain HTTP is for a private network only. Before the server is reachable from
the internet it needs TLS in front of it: a reverse proxy on the host, the
port published on `127.0.0.1` only (`PublishPort=127.0.0.1:8080:8080`), and
`trusted-proxy <the proxy's address>` in `toskr.conf`, as
[limits.md](limits.md) explains.

## Looking after it

| To | Run |
|---|---|
| see what it says | `journalctl -u toskr` |
| restart it | `sudo systemctl restart toskr` |
| take a new image | pull as above, then restart |
| see the mail queue | the `account add` line above with `mail status --config /data/toskr.conf` |
| back it up | stop it, copy `/var/lib/toskr`, start it |

The server ends itself if it can no longer serve, and systemd starts it
again.

## Mail

Notification mail is not set up by these steps. Once the server runs, see
[notification-mail.md](notification-mail.md): the DKIM key goes into
`/var/lib/toskr`, the mail options into `toskr.conf`, and the relay's
password into the unit file as `Environment=` lines under `[Service]`, or an
`EnvironmentFile=` that only root can read.
