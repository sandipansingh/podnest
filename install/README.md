# Installer

| File | What it is |
|---|---|
| `install.sh` | What people run: `curl -fsSL https://podnest.dev/install.sh \| sh`. Checks the server, installs Docker, starts Podnest on a free address from sslip.io, or on `--domain` and `--apps-domain` |
| `server/` | The files of one version. They travel inside the Podnest image, so scripts and program always fit together |
| `server/podnest-admin` | `status`, `update`, `back`, `recover`, `use-postgres`, `restore-database`, `uninstall`. Passes `reset-password`, `reset-two-factor`, `change-email` and `tunnel-off` on to `podnest-server admin` |
| `server/podnest-firewall` | Keeps apps out of the server's private network. See below |
| `server/podnest-room` | Brings the server through a full disk. See below |
| `tests/` | See below |

## On the server

| Path | Holds |
|---|---|
| `/opt/podnest` | Scripts, Compose file, and the settings in `.env` |
| `/var/lib/podnest/data` | Database, `secret.key`, `setup-token` |
| `/var/lib/podnest/caddy`, `/postgres` | Certificates and routes, PostgreSQL's files |
| `/var/lib/podnest/updates` | A copy from before each of the last three updates, and from before the move to PostgreSQL |
| `/var/lib/podnest/backups` | Backups of databases, if they are kept on the server. Only `engine` sees it. Uninstall keeps it unless told otherwise |
| `/var/lib/podnest/run` | The sockets of `engine` and of Caddy's admin |
| `/var/lib/podnest/spare-room` | 256 MB that are kept back for a full disk |
| `/usr/local/lib/podnest` | `podnest-firewall`. Uninstall leaves it there while hosted apps stay |

## How an update stays safe

1. Download the new version. Nothing has stopped yet.
2. Stop `web` and `engine`. Hosted sites and Caddy keep running.
3. Copy the database and the scripts, then start the new version.
4. If it does not answer, put the copy back and start the old version.

A note in `updates/in-progress` says how far it got. If a step fails, such as the copy of the database, the
script reads the note and goes back at once. If the server loses power, the service `podnest-recover` does so
after the restart. If the script was killed, or going back failed, `podnest-room` does it within a minute, or as
soon as the disk has space. If the new version already ran by then, what people did in between is undone. Once the copy is back, the note only asks for a start, so that nothing puts the copy
over newer work.

`back` also returns Podnest's database, so deploys and settings made since the update are undone. It
saves today's state first and prints the command that brings it back.

`use-postgres` moves Podnest's own data from SQLite to PostgreSQL with the same steps: copy, change, check,
and back to SQLite if anything fails. A copy knows which of the two it came from, so `back` also works across
the move.

`restore-database` helps when the SQLite file is damaged. Podnest then stops, says so in its log and at
`/health`, and hosted sites keep running. `engine` keeps the last four copies, one every 6 hours, in
`data/copies`. The command tries them, the newest first, and keeps the damaged file in `data/damaged-…`.

`recovery-file` prints the key and where the backups are, and `install.sh --restore FILE` uses it to bring
Podnest back on a new server. `restore-server FILE` does the same on a new install that nobody has set up.

`change-domain` gives Podnest other domains. It keeps the old ones in `/opt/podnest/domains-before`, and
`change-domain --back` uses them again. It refuses names that an app has as its own domain. If Podnest does not
start with the new ones, it goes back by itself. With `--or-go-back` it also does so if the dashboard does not
answer at its new address in the end. If the server loses power before that, nothing goes back by itself: run
`change-domain --back`. After a move, everybody has to sign in again, and no app can ever get the dashboard's old
name, because browsers and programs may still send their sign-ins there.

`PODNEST_CERTIFICATE_EMAIL=you@example.com` in `/opt/podnest/.env`, and then `podnest-admin start`, lets Caddy ask
ZeroSSL when Let's Encrypt fails. It is off by default because both companies then get that address.

`PODNEST_PROXIES=203.0.113.7,198.51.100.0/24` in `/opt/podnest/.env`, and then `podnest-admin start`, names the web
servers or the CDN in front of this server. Only they are believed about who a visitor is and whether that one
came with HTTPS.

`install.sh --bind 203.0.113.7` uses the ports 80 and 443 only on that IPv4 address of the server, so another web
server can use the others. It is `PODNEST_BIND` in `/opt/podnest/.env`. Empty means all addresses, as before.

`podnest-admin trust FILE` lets `web` and `engine` trust a company's own certificate authority too. At each start the
list of the image and the own one become `/var/lib/podnest/certificates/all.pem`, which both can only read.

`PODNEST_HTTP3=on` in `/opt/podnest/.env`, and then `podnest-admin start`, offers HTTP/3 to visitors. It is off
because many providers let only TCP through to port 443, and browsers would try UDP for 30 days.

`PODNEST_DASHBOARD=off` in the same file, and then `podnest-admin start`, is API-only mode: `web` sends no pages,
and the API and the `podnest` program work as before. `install.sh --no-dashboard` starts that way. `on` brings the
dashboard back. Updates keep the choice.

The dashboard can ask for an update too. `engine` writes a version or `latest` to `update-request`, next to
its socket. A second line, `automatic`, means that nobody asked. The server then leaves out a version that did
not start, or that somebody went back from, and waits for the next one. Its name is in `updates/left-out`.
A version from before this file is told that the update failed, which ends its automatic updates until the next
update by hand. systemd notices, and `podnest-admin requested-update` runs the same update as root. It answers in
`update-status.json` with `state` (`running`, `done` or `failed`), `version`, `tried`, `message` and `at`. After
going back to such an old version, `went_back` is there too, and later versions then know that nothing failed.
An update in a terminal that went well deletes an answer that says `failed`. `version` is the installed one.
`tried` is the one to install, and empty until it is known. `web` sees that folder read-only, but it shares the
database with `engine`. So whatever makes `engine` write a request must go through `podnest_actions::run`, which
checks the permission.

The settings change the domains in the same way. `engine` writes `domains-request`, with the domain of the
dashboard in the first line and the one of the apps in the second. `podnest-admin requested-domains` checks both
again, runs `change-domain --or-go-back`, and answers in `domains-status.json`. There, `tried` is the new domain of
the dashboard. Behind a tunnel it refuses, because the server cannot tell whether the new address works.

`stop-sites` keeps all visitors out, also of the dashboard, until `start-sites`. It takes Caddy's restart rule away
and stops it. A stopped Caddy without that rule means "on purpose": Docker, `start` and updates leave it alone.

`ipv6 on` adds `ipv6.yml` to `compose.yml`, which gives the network of `engine` IPv6, so that it reaches servers
with only an IPv6 address. It is off at first, because Docker cannot make such a network where Linux has no IPv6,
and then Podnest would not start. Docker also makes the server pass on IPv6 packets, and Linux then no longer
listens to its router. So `podnest-admin` keeps it listening, in `/etc/sysctl.d/90-podnest-ipv6.conf`.
`ipv6 off` removes that file, but the server passes on IPv6 packets until its next restart. A switch that was cut
off is finished by `recover`, which `podnest-room` also runs each minute.

`ipv6-visitors on` adds `ipv6-visitors.yml` in the same way. It gives the network `podnest`, which Caddy and `web`
are in, IPv6. Docker then passes on who comes over IPv6, instead of its own address. Caddy is made again for that,
so all sites pause for a few seconds, and it joins the networks of the apps again. Once the network is there, it
decides whether the file is used, not the setting: with another network than before, Docker Compose stops Caddy and
`web` first, and cannot go on while a helper is in the network. So going back to a version without the file takes
the network away before.

A new Caddy version is only installed with `update --with-caddy`, because it pauses sites for a moment.

## What apps can reach

`podnest-firewall` sets rules in the iptables table `mangle`, in chains of its own named `PODNEST-*`. They only
look at packets from the networks of apps and builds, so they cannot get in the way of SSH.

One more rule, `podnest-size`, counts for all containers. Where the server's network card takes packets of less
than 1500 bytes, as in some clouds and behind a VPN, it makes the packets of new connections fit. Without it,
large downloads in a container can hang. It changes nothing on other servers.

| From an app to | First team | Other teams, previews and builds |
|---|---|---|
| The internet, and sites on this server | yes | yes |
| Apps in the same environment | yes | yes |
| Other machines in the server's private network | yes | no |
| The server's own programs, on any address | no | no |
| The address where a cloud hands out its keys | no | no |
| The server's DNS servers, only port 53 | yes | yes |

- What is blocked gets no answer, so a program waits until its own time limit.
- `engine` names each network's bridge after what it may reach: `podnest-x…` or `podnest-l…`.
- Networks that an older Podnest made have no such name. `podnest-admin start` finds them, and they get the
  rules for other teams, also if they belong to the first team.
- `podnest-firewall.service` sets the rules before Docker starts. The timer puts them back within a minute
  if another program removes them, and `podnest-firewall.path` when the server gets other DNS servers.

## A full disk

Without any free space Docker cannot start a container, and after a restart it does not even find all of them.

- `podnest-room` keeps a file of 256 MB, `spare-room`, once 3 GB are free. When less than 100 MB are left, it
  deletes the file and says so in the server's log. `podnest-room-boot.service` does this before Docker starts,
  and the timer each minute.
- When there is room again, it starts the parts of Podnest that could not run, and keeps the space back again.
  `engine` starts the apps. A part that a person stopped while the disk was not full stays stopped.
- `restore-database` needs room for two copies of the database, and changes nothing without it.
- Caddy saves its config without care for a full disk or a power cut. If only half of it is there, it is put
  aside when Caddy starts, and `engine` brings the sites back within about a minute.
- **Not covered:** Docker's data on another disk than `/var/lib/podnest`, a server without systemd, and a disk
  that fills up again after the 256 MB are given up. If a container is missing then, free some space and run
  `systemctl restart docker`.

## What the image must do

The scripts depend on this. Change both sides together.

- The start program takes `web`, `engine` or `admin`, and is also in the path as `podnest-server`.
- The label `org.opencontainers.image.version` holds the version, such as `0.1.0`. The newest release is
  also tagged `latest`.
- `/usr/share/podnest` holds everything in `install/server`.
- `web` answers 200 on `GET /api/v1/system/health`, and `engine` on `GET /health` on its socket, once they
  can work. An update that does not reach this in 3 minutes is undone.
- `web` accepts `/setup?token=…` when it matches `<data dir>/setup-token`, and deletes that file afterwards.
- The key is `<data dir>/secret.key`. Database files in the data dir have `.db` in their name.
- `admin copy-database` copies everything from `PODNEST_DATABASE_URL` to `PODNEST_NEW_DATABASE_URL`, an empty
  PostgreSQL database, while `web` and `engine` are stopped. It changes nothing in the old one, and fails
  unless everything arrived.
- `admin recovery-file` prints the recovery file. `admin restore-server` reads one from standard input while
  `web` and `engine` are stopped. It refuses an install that is set up, and changes nothing when it fails.
- `admin check-domains [--back] DASHBOARD APPS` fails if an app has a domain of its own that would clash with
  these. Without `--back`, also if an app could get a name that the dashboard had.
- `admin remember-address NAME` keeps an earlier name of the dashboard away from apps. `admin sign-everybody-out`
  ends all sessions.
- `web`, `engine` and Caddy run as one ordinary user, 10001, whatever the image says. The key and the
  sockets are open to that user only, so they need the same one. Only `engine` is in Docker's group, which
  is as powerful as root. It has no other rights: work that needs root on the server runs in a container.
- `web` also has a read-only disk, except its data dir and `/tmp`.
- `engine` puts the label `dev.podnest.managed` on every container, network, volume and image of hosted
  apps, and `dev.podnest.part` on helpers of its own, such as BuildKit, and their volumes. Uninstall finds
  them that way. It also removes the image each app container uses. **Not solved yet:** images of older
  deploys whose container is gone and that have no label stay behind, until Task 12 decides their names.
- Do not change the networks in `compose.yml` between versions: Docker would have to recreate them.

## Tests

```
install/tests/clean-system.sh                           # five systems side by side, in containers
PODNEST_THROWAWAY=yes install/tests/firewall.sh         # what apps can reach, with a private network made here
install/tests/room.sh                                   # podnest-room, with a small disk in memory
PODNEST_THROWAWAY=yes install/tests/on-server.sh        # the whole life of an install, on this machine
# or a part of it: sqlite, postgres, to-postgres, damaged-database, lost-server, change-domain, own-authority,
# broken-updates, automatic-updates, one-address, ipv6 (needs a machine with IPv6, or it tries only the refusal)
# and "on-server.sh before-restart", a restart of the server, then "on-server.sh after-restart"
PODNEST_THROWAWAY=yes install/tests/played-server.sh    # all of that on five played servers with systemd
PODNEST_THROWAWAY=yes install/tests/real-server.sh start # on a rented, empty server: the public line, a restart and four power cuts. It says what else it needs
PODNEST_THROWAWAY=yes install/tests/second-server.sh start # after that one with KEEP=1: a real second server. It says what else it needs
PODNEST_THROWAWAY=yes install/tests/second-server-play/play.sh up IMAGE # plays both of these servers on this machine, then: play.sh start, play.sh remove
```

`on-server.sh` uses a stand-in for the Podnest image (`tests/stand-in`), and refuses to run where Podnest is
installed.
