# Runbook: install Ratatoskr on a clean Fedora Server 45 host

This is written for an agent that can get a root shell on the host and has
nothing else: no copy of the repository is needed. Do the steps in order. Each
has a check; do not go on until the check passes. If a check fails and the
step does not say what to do, stop and report (see "When something fails").

Ratatoskr is a collaboration server. It runs as one container under systemd,
by way of Podman's Quadlet, and keeps everything in `/var/lib/toskr`.

These steps were first run on a Fedora Server 45 host on 2026-12-31 and
corrected from what was found. If something here is still wrong, report it
exactly.

## What you must be given before you start

Do not invent, guess or default any of these. If one is missing, ask the
owner and wait.

| Name | What it is | How you get it |
|---|---|---|
| `DOMAIN` | The domain the server serves, such as `example.org`. It is the part after `@` in every account address. **It cannot be changed after step 4.** | The owner tells you. Confirm it back to them before step 4. |
| `ADMIN_ADDRESS` | The first account, `someone@DOMAIN`. | The owner tells you. |
| `ADMIN_NAME` | That person's display name. | The owner tells you. |
| Registry token | A GitHub token for user `theronconrey` with the `read:packages` scope only. | The owner puts it, as one line, in `/run/toskr-registry-token` (mode 600) on the host. `/run` is kept in memory, so nothing stays on the disk; it is emptied by a reboot. Never ask for it in chat. |
| Account password | The first account's password, 12 characters or more. | The owner puts it, as one line, in `/run/toskr-admin-password` (mode 600) on the host. Never ask for it in chat. |

## Rules

- Never print, log, echo or paste the token or the password, and never put
  either on a command line. Read them from their files as shown.
- Never run `setup` when `/var/lib/toskr/toskr.conf` exists, and never delete
  or empty `/var/lib/toskr`. If it already holds anything, stop and report;
  if a server is installed there already, you want "To update" below instead.
- Do not disable or relax SELinux, and do not turn off the firewall.
- The server speaks plain HTTP. Publish it on the host's private address only,
  never on every address and never on a public one. The unit file decides
  this. **The firewall does not**: Podman passes a published port on before
  firewalld's list of open ports is looked at.
- Do not set up DNS, TLS, a reverse proxy or mail: those are later work.
- Once the service runs, never start another container on `/var/lib/toskr`. It
  would take the files' SELinux label from the running server, which could
  then not read its own store until restarted. Use `podman exec toskr toskr
  ...` as step 8 shows.
- Change nothing else on the host: no other packages, services or users.
- You do not record anything in the project's gate (`gate.py`). You report
  evidence; the owner attests.

## Step 1. Check the host

Start a root shell and stay in it for every step. `sudo` before each command
is not enough, because some of them read and write files as the shell itself.

```
sudo -i
```

```
set -u
source /etc/os-release && echo "$NAME $VERSION_ID"
uname -m
getenforce
id -u
```

Check: it prints `Fedora Linux 45`, `x86_64`, and `0` for the user id. `getenforce` may say
anything; note what it says.

If the release is not 45 or the machine is not `x86_64`: stop and report. The
image is built for x86_64 only.

```
dnf install -y podman curl
podman --version
test -d /var/lib/toskr && ls -A /var/lib/toskr
ss -ltnp | grep ':8080 ' || echo "port 8080 is free"
```

Check: Podman is 5.0 or later. `/var/lib/toskr` is absent or empty. Port 8080
is free. If the directory holds anything, or the port is taken: stop and
report.

Now find the address people will use:

```
ip -4 -brief address show scope global
```

Check: exactly one address in it is the host's own on the private network: in
`192.168.0.0/16`, `10.0.0.0/8` or `172.16.0.0/12`. Do not count Podman's or a
VPN's (interfaces such as `podman0`, `tailscale0`, `wg0`). That is
`HOST_ADDRESS`. If there is none, or more than one, stop and ask the owner.
Public IPv6 addresses do not matter: the server is not published on them. The
address must stay the same: tell the owner to reserve it in their router if it
comes from DHCP.

## Step 2. Log in to the registry and pull the image

```
test -s /run/toskr-registry-token || echo "MISSING: ask the owner for the token file"
install -d -m 755 /etc/containers
podman login --authfile /etc/containers/toskr-auth.json \
    --username theronconrey --password-stdin ghcr.io < /run/toskr-registry-token
chmod 600 /etc/containers/toskr-auth.json
rm -f /run/toskr-registry-token
podman pull --authfile /etc/containers/toskr-auth.json ghcr.io/theronconrey/ratatoskr:latest
podman image inspect ghcr.io/theronconrey/ratatoskr:latest --format '{{.Digest}} {{.Created}}'
podman run --rm ghcr.io/theronconrey/ratatoskr:latest --version
```

Check: login says `Login Succeeded!`; the last command prints `toskr` and a
version. Keep the digest line for your report.

If login or pull is refused (`denied`, `unauthorized`): the token is wrong, has
expired or lacks `read:packages`. Stop and ask the owner for a new token file.
Do not try other registries or image names.

## Step 3. Confirm the domain with the owner

Say to the owner: "The server's domain will be `DOMAIN`. Accounts will be
`name@DOMAIN`. This cannot be changed later. Go ahead?" Wait for a yes.

## Step 4. Write the configuration

Put the real values in place of the capitals here and in every later step.

```
IMAGE=ghcr.io/theronconrey/ratatoskr:latest
install -d -m 700 /var/lib/toskr
podman run --rm -v /var/lib/toskr:/data:Z,U "$IMAGE" \
    setup --domain DOMAIN --dir /data --listen 0.0.0.0:8080
cat /var/lib/toskr/toskr.conf
```

Check: the file's three option lines are exactly

```
domain DOMAIN
store /data/store.sqlite
listen 0.0.0.0:8080
```

with the domain in lower case. `0.0.0.0:8080` is the address inside the
container, not the host's.

If `setup` says the file `is already there and is left as it is`, something
ran before you: stop and report. Do not delete the file.

## Step 5. Create the first account

```
test -s /run/toskr-admin-password || echo "MISSING: ask the owner for the password file"
podman run --rm -i -v /var/lib/toskr:/data:Z,U "$IMAGE" \
    account add --config /data/toskr.conf ADMIN_ADDRESS "ADMIN_NAME" \
    < /run/toskr-admin-password
rm -f /run/toskr-admin-password
ls -l /var/lib/toskr
```

Check: the command exits 0, and `/var/lib/toskr` now holds `toskr.conf`,
`store.sqlite` and `store.sqlite.search`.

If it refuses the address, the address is not on `DOMAIN`: ask the owner. If
it refuses the password, ask the owner for a new password file. Do not make
up a password.

This form of the command is only for now, before the service runs.

## Step 6. Install the unit file

Write this file, with the address from step 1 in place of `HOST_ADDRESS` and
nothing else changed, to `/etc/containers/systemd/toskr.container`:

```
install -d -m 755 /etc/containers/systemd
cat > /etc/containers/systemd/toskr.container <<'UNIT'
[Unit]
Description=Ratatoskr collaboration server
Wants=network-online.target
After=network-online.target

[Container]
Image=ghcr.io/theronconrey/ratatoskr:latest
ContainerName=toskr
Volume=/var/lib/toskr:/data:Z,U
PublishPort=HOST_ADDRESS:8080:8080
Exec=serve --config /data/toskr.conf
NoNewPrivileges=true
DropCapability=ALL
ReadOnly=true
StopTimeout=20

[Service]
Environment=REGISTRY_AUTH_FILE=/etc/containers/toskr-auth.json
Restart=always
RestartSec=2
TimeoutStartSec=300

[Install]
WantedBy=multi-user.target
UNIT
/usr/lib/systemd/system-generators/podman-system-generator --dryrun 2>&1 | tail -30
```

```
grep PublishPort /etc/containers/systemd/toskr.container
```

Check: the line has the host's private address, not a bare `8080:8080`. The
dry run prints a `toskr.service` with an `ExecStart=` line that runs `podman
run`, and no line that starts with `quadlet-generator` and reports an error.

## Step 7. Start it

```
systemctl daemon-reload
systemctl start toskr.service
sleep 3
systemctl is-active toskr.service
systemctl is-enabled toskr.service
journalctl -u toskr.service -n 20 --no-pager
curl -fsS --max-time 10 http://HOST_ADDRESS:8080/ | grep -i -o '<title>[^<]*</title>'
```

Check: `is-active` says `active`. `is-enabled` says `generated` (Quadlet
units start at boot by their `[Install]` section; do not run
`systemctl enable`). The journal has a line `toskr: serving on
http://0.0.0.0:8080/`. `curl` prints a `<title>` element.

## Step 8. Check who can reach it, and that its data is readable

```
podman port toskr
podman exec toskr toskr mail status --config /data/toskr.conf
```

Check: `podman port` prints `8080/tcp -> HOST_ADDRESS:8080` and nothing else;
if it says `0.0.0.0`, stop the service and correct step 6. The second command
prints a line of mail counts that are all zero.

Leave the firewall as it is.

## Step 9. Check that it stops cleanly and survives a restart

```
systemctl restart toskr.service
sleep 3
systemctl is-active toskr.service
journalctl -u toskr.service -n 40 --no-pager | grep -E 'toskr: stopped|SIGKILL|Failed with result'
curl -fsS --max-time 10 http://HOST_ADDRESS:8080/ | grep -i -c '<title>'
podman exec toskr toskr mail status --config /data/toskr.conf
ausearch --input-logs -m avc -ts recent </dev/null 2>/dev/null | grep -c toskr
```

Check: `active`; a line `toskr: stopped`, and none with `SIGKILL` or `Failed
with result`; `1`; the zero mail counts; and `0` SELinux denials. Keep
`--input-logs` and `</dev/null` as they are: without them `ausearch` reads
the script it is part of when the steps are sent over `ssh`, finds nothing,
and says `0` whatever has happened.

Do not reboot the host unless the owner asks you to. If they do, repeat the
checks of this step, except the one for `toskr: stopped`, after it comes back.

## Step 10. Report to the owner

Send the owner, with the token and password nowhere in it:

1. The output of `cat /etc/os-release | head -4`, `uname -r`, `getenforce` and
   `podman --version`.
2. The image digest line from step 2.
3. The output of `systemctl status toskr.service --no-pager | head -12`.
4. The `<title>` line from step 7 and the date and time (UTC) you got it:
   `date -u +%Y-%m-%dT%H:%M:%SZ`.
5. The address to open: `http://HOST_ADDRESS:8080/`, and the account to
   sign in as.
6. Every step where what happened differed from what this runbook says, with
   the exact command and output, even if you got past it.

Then ask the owner to open the address in a browser and sign in. The project's
check for this install is that the owner starts a wave there and sees it again
after `systemctl restart toskr`; that is theirs to do and to attest.

## When something fails

Stop at the failing step. Do not try a different approach that this runbook
does not name. Collect and report:

```
systemctl status toskr.service --no-pager | head -20
journalctl -u toskr.service -n 60 --no-pager
podman ps -a --filter name=toskr
ls -lZ /var/lib/toskr
ausearch --input-logs -m avc -ts recent </dev/null 2>/dev/null | tail -20
```

Known trouble and the one thing to try for each:

| Sign | Likely cause | Try once |
|---|---|---|
| `database is locked`, `store error` or `Permission denied` on `/data` in the journal | The files' SELinux label is not the running container's, usually because another container was started on the same directory. | `systemctl restart toskr.service`, which labels them again. If it comes back, report the `ls -lZ` output. |
| `toskr.service` not found after `daemon-reload` | Quadlet rejected the unit file. | Run the dry run from step 6 and report its error line. |
| The service starts and stops in a loop | The server refuses its configuration or store. | Report the journal. Do not edit `toskr.conf`. |
| `curl` cannot connect but the service is active | The port is not published. | `podman port toskr` and report. |
| Pull fails at start with `unauthorized` | The service cannot read the registry login. | Check that `/etc/containers/toskr-auth.json` exists and is mode 600, then start again. |

## To update a server that is already installed

This replaces the image, and the unit file if it has changed, and keeps the
data. Do steps 1 to 10 for a first install only. The registry login from the
first install is still in place.

```
sudo -i
```

```
IMAGE=ghcr.io/theronconrey/ratatoskr:latest
podman image inspect "$IMAGE" --format '{{.Digest}} {{.Created}}'
podman pull --authfile /etc/containers/toskr-auth.json "$IMAGE"
podman image inspect "$IMAGE" --format '{{.Digest}} {{.Created}}'
systemctl stop toskr.service
BACKUP=/var/lib/toskr-backup-$(date -u +%Y%m%dT%H%M%SZ)
cp -a /var/lib/toskr "$BACKUP" && ls -l "$BACKUP"
```

Check: the digest changed (if not, there is nothing newer: start the service
again and say so), the service has stopped, and the copy holds
`toskr.conf`, `store.sqlite` and `store.sqlite.search`. The copy holds
everything people wrote and the password hashes: leave its permissions as
they are.

If you were given a new unit file, write it as in step 6, with the
`PublishPort` address the old one has. Then:

```
systemctl daemon-reload
systemctl start toskr.service
```

Then do the checks of steps 7, 8 and 9. Mail counts need not be zero on a
server in use. Report both digests, the name of the copy, and the checks, and
ask the owner to see that a wave they know is there with its text.

To go back, only if the owner asks: a newer version may have changed the
store in a way an older one refuses, so the old image needs the old data, and
whatever was written since the update is lost. Stop the service, move
`/var/lib/toskr` aside (do not delete it), copy the backup to
`/var/lib/toskr` with `cp -a`, put `ghcr.io/theronconrey/ratatoskr@` and the
old digest in the unit file's `Image=` line, then `systemctl daemon-reload`
and start.

## To undo everything

Only if the owner asks. This removes the server and, with the last line, all
of its data.

```
systemctl stop toskr.service
rm -f /etc/containers/systemd/toskr.container
systemctl daemon-reload
podman rmi ghcr.io/theronconrey/ratatoskr:latest
rm -f /etc/containers/toskr-auth.json
# Destroys every wave and account. Ask the owner again before this line.
rm -rf /var/lib/toskr
# Copies made by updates, if any, are in /var/lib/toskr-backup-*.
```
