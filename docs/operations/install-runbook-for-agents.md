# Runbook: install Ratatoskr on a clean Fedora Server 45 host

This is written for an agent that has a root shell (or `sudo`) on the host and
nothing else: no copy of the repository is needed. Do the steps in order. Each
has a check; do not go on until the check passes. If a check fails and the
step does not say what to do, stop and report (see "When something fails").

Ratatoskr is a collaboration server. It runs as one container under systemd,
by way of Podman's Quadlet, and keeps everything in `/var/lib/toskr`.

These steps passed in a hosted build that runs the image the way the unit
file below does. They have not yet been run on a real Fedora Server 45 host,
so a failure here may be a fault in this runbook: report it exactly.

## What you must be given before you start

Do not invent, guess or default any of these. If one is missing, ask the
owner and wait.

| Name | What it is | How you get it |
|---|---|---|
| `DOMAIN` | The domain the server serves, such as `example.org`. It is the part after `@` in every account address. **It cannot be changed after step 4.** | The owner tells you. Confirm it back to them before step 4. |
| `ADMIN_ADDRESS` | The first account, `someone@DOMAIN`. | The owner tells you. |
| `ADMIN_NAME` | That person's display name. | The owner tells you. |
| Registry token | A GitHub token for user `theronconrey` with the `read:packages` scope only. | The owner puts it, as one line, in `/root/toskr-registry-token` (mode 600) on the host. Never ask for it in chat. |
| Account password | The first account's password, 12 characters or more. | The owner puts it, as one line, in `/root/toskr-admin-password` (mode 600) on the host. Never ask for it in chat. |

## Rules

- Never print, log, echo or paste the token or the password, and never put
  either on a command line. Read them from their files as shown.
- Never run `setup` when `/var/lib/toskr/toskr.conf` exists, and never delete
  or empty `/var/lib/toskr`. If it already holds anything, stop and report.
- Do not disable or relax SELinux, and do not turn off the firewall.
- The server speaks plain HTTP. Open port 8080 to the private network only.
  Do not publish it to the internet, and do not set up DNS, TLS, a reverse
  proxy or mail: those are later work.
- Change nothing else on the host: no other packages, services or users.
- You do not record anything in the project's gate (`gate.py`). You report
  evidence; the owner attests.

## Step 1. Check the host

```
set -u
source /etc/os-release && echo "$NAME $VERSION_ID"
uname -m
getenforce
id -u
```

Check: it prints `Fedora Linux 45`, `x86_64`, and `0` for the user id (or you
have `sudo`; then put `sudo` before every command below). `getenforce` may say
anything; note what it says.

If the release is not 45 or the machine is not `x86_64`: stop and report. The
image is built for x86_64 only.

```
dnf install -y podman firewalld curl
podman --version
test -d /var/lib/toskr && ls -A /var/lib/toskr
ss -ltnp | grep ':8080 ' || echo "port 8080 is free"
```

Check: Podman is 5.0 or later. `/var/lib/toskr` is absent or empty. Port 8080
is free. If the directory holds anything, or the port is taken: stop and
report.

## Step 2. Log in to the registry and pull the image

```
test -s /root/toskr-registry-token || echo "MISSING: ask the owner for the token file"
install -d -m 755 /etc/containers
podman login --authfile /etc/containers/toskr-auth.json \
    --username theronconrey --password-stdin ghcr.io < /root/toskr-registry-token
chmod 600 /etc/containers/toskr-auth.json
shred -u /root/toskr-registry-token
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
test -s /root/toskr-admin-password || echo "MISSING: ask the owner for the password file"
podman run --rm -i -v /var/lib/toskr:/data:Z,U "$IMAGE" \
    account add --config /data/toskr.conf ADMIN_ADDRESS "ADMIN_NAME" \
    < /root/toskr-admin-password
shred -u /root/toskr-admin-password
ls -l /var/lib/toskr
```

Check: the command exits 0, and `/var/lib/toskr` now holds `toskr.conf`,
`store.sqlite` and `store.sqlite.search`.

If it refuses the address, the address is not on `DOMAIN`: ask the owner. If
it refuses the password, ask the owner for a new password file. Do not make
up a password.

## Step 6. Install the unit file

Write this file exactly, to `/etc/containers/systemd/toskr.container`:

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
PublishPort=8080:8080
Exec=serve --config /data/toskr.conf
NoNewPrivileges=true
DropCapability=ALL
ReadOnly=true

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

Check: the dry run prints a `toskr.service` with an `ExecStart=` line that
runs `podman run`, and no line that starts with `quadlet-generator` and
reports an error.

## Step 7. Start it

```
systemctl daemon-reload
systemctl start toskr.service
sleep 3
systemctl is-active toskr.service
systemctl is-enabled toskr.service
journalctl -u toskr.service -n 20 --no-pager
curl -fsS --max-time 10 http://127.0.0.1:8080/ | grep -i -o '<title>[^<]*</title>'
```

Check: `is-active` says `active`. `is-enabled` says `generated` (Quadlet
units start at boot by their `[Install]` section; do not run
`systemctl enable`). The journal has a line `toskr: serving on
http://0.0.0.0:8080/`. `curl` prints a `<title>` element.

## Step 8. Open the port to the private network

```
systemctl enable --now firewalld
firewall-cmd --permanent --add-port=8080/tcp
firewall-cmd --reload
firewall-cmd --list-ports
hostname -I
```

Check: `8080/tcp` is listed. Note the host's address for your report.

If the host has an address on the public internet (anything outside
10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 100.64.0.0/10 and the IPv6 ranges
fc00::/7 and fe80::/10), do not run this step. Stop and tell the owner that
the host is internet-facing and that the port has been left closed.

## Step 9. Check that it survives a restart

```
systemctl restart toskr.service
sleep 3
systemctl is-active toskr.service
curl -fsS --max-time 10 http://127.0.0.1:8080/ | grep -i -c '<title>'
podman run --rm -v /var/lib/toskr:/data:Z,U ghcr.io/theronconrey/ratatoskr:latest \
    mail status --config /data/toskr.conf
```

Check: `active`, `1`, and a line of mail counts that are all zero.

Do not reboot the host unless the owner asks you to. If they do, repeat the
first three commands after it comes back.

## Step 10. Report to the owner

Send the owner, with the token and password nowhere in it:

1. The output of `cat /etc/os-release | head -4`, `uname -r`, `getenforce` and
   `podman --version`.
2. The image digest line from step 2.
3. The output of `systemctl status toskr.service --no-pager | head -12`.
4. The `<title>` line from step 7 and the date and time (UTC) you got it:
   `date -u +%Y-%m-%dT%H:%M:%SZ`.
5. The address to open: `http://<host address>:8080/`, and the account to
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
ausearch -m avc -ts recent 2>/dev/null | tail -20
```

Known trouble and the one thing to try for each:

| Sign | Likely cause | Try once |
|---|---|---|
| `Permission denied` on `/data` in the journal | The data directory's owner or SELinux label is wrong. | `chcon -R -t container_file_t /var/lib/toskr` then start again. If it still fails, report the `ls -lZ` output. |
| `toskr.service` not found after `daemon-reload` | Quadlet rejected the unit file. | Run the dry run from step 6 and report its error line. |
| The service starts and stops in a loop | The server refuses its configuration or store. | Report the journal. Do not edit `toskr.conf`. |
| `curl` cannot connect but the service is active | The port is not published. | `podman port toskr` and report. |
| Pull fails at start with `unauthorized` | The service cannot read the registry login. | Check that `/etc/containers/toskr-auth.json` exists and is mode 600, then start again. |

## To undo everything

Only if the owner asks. This removes the server and, with the last line, all
of its data.

```
systemctl stop toskr.service
rm -f /etc/containers/systemd/toskr.container
systemctl daemon-reload
firewall-cmd --permanent --remove-port=8080/tcp && firewall-cmd --reload
podman rmi ghcr.io/theronconrey/ratatoskr:latest
rm -f /etc/containers/toskr-auth.json
# Destroys every wave and account. Ask the owner again before this line.
rm -rf /var/lib/toskr
```
