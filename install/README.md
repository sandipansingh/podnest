# Installer

| File | What it is |
|---|---|
| `install.sh` | What people run: `curl -fsSL https://podnest.dev/install.sh \| sudo bash`. Checks the server, installs Docker, asks for the two domains, starts Podnest |
| `server/` | The files of one version. They travel inside the Podnest image, so scripts and program always fit together |
| `server/podnest-admin` | `status`, `update`, `back`, `recover`, `use-postgres`, `restore-database`, `uninstall`. Passes `reset-password`, `reset-two-factor`, `change-email` and `tunnel-off` on to `podnest-server admin` |
| `server/podnest-firewall` | Keeps apps out of the server's private network. See below |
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
| `/usr/local/lib/podnest` | `podnest-firewall`. Uninstall leaves it there while hosted apps stay |

## How an update stays safe

1. Download the new version. Nothing has stopped yet.
2. Stop `web` and `engine`. Hosted sites and Caddy keep running.
3. Copy the database and the scripts, then start the new version.
4. If it does not answer, put the copy back and start the old version.

A note in `updates/in-progress` says how far it got. If the server loses power, the service
`podnest-recover` reads the note after the restart and goes back.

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

The dashboard can ask for an update too. `engine` writes a version or `latest` to `update-request`, next to
its socket. systemd notices, and `podnest-admin requested-update` runs the same update as root. It answers in
`update-status.json` with `state` (`running`, `done` or `failed`), `version`, `tried`,
`message` and `at`. `version` is the installed one. `tried` is the one to install, and empty until it is
known. `web` sees that folder read-only, but it shares the database with
`engine`. So whatever makes `engine` write a request must go through `podnest_actions::run`, which checks the
permission.

A new Caddy version is only installed with `update --with-caddy`, because it pauses sites for a moment.

## What apps can reach

`podnest-firewall` sets rules in the iptables table `mangle`, in chains of its own named `PODNEST-*`. They only
look at packets from the networks of apps and builds, so they cannot get in the way of SSH.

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
install/tests/clean-system.sh                           # three systems side by side, in containers
PODNEST_THROWAWAY=yes install/tests/firewall.sh         # what apps can reach, with a private network made here
PODNEST_THROWAWAY=yes install/tests/on-server.sh        # the whole life of an install, on this machine
# or a part of it: sqlite, postgres, to-postgres, damaged-database, lost-server
# and "on-server.sh before-restart", a restart of the server, then "on-server.sh after-restart"
PODNEST_THROWAWAY=yes install/tests/played-server.sh    # all of that on three played servers with systemd
```

`on-server.sh` uses a stand-in for the Podnest image (`tests/stand-in`), and refuses to run where Podnest is
installed.
