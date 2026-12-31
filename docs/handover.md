# Handover from Foundation

What the foundation does today, what it does not do yet, and what you could not guess from the code.
For how it should work, read [design.md](design.md). Written on 31 December 2026.

## What works

A person can install Podnest on a server, create an account, a project and an app, deploy it from a
public Git repository or a ready-made image, push a new version and go back. `make e2e` tests this
with the real programs, on SQLite and PostgreSQL, while someone visits the site.

On 31 December it was installed on a real server (Ubuntu 24.04, ARM64). An app with a Dockerfile was
live after 10 seconds, and a Node app after 63.

| Memory when idle | `web` | `engine` | Caddy | Together |
|---|---|---|---|---|
| Test machine (Intel), after 10 minutes | 37 MB | 27 MB | 46 MB | 111 MB |
| Real server (ARM64), from `docker stats` | 18 MB | 6 MB | 15 MB | 38 MB |

The two rows were measured in different ways, so do not compare them with each other. The limit is
150 MB.

## What is not finished

| Missing | What happens now |
|---|---|
| Private images | A deploy fails with "planned, but not built yet". `deploy/source.rs` is the one place |
| Sources `upload` and `inline` | The same |
| Moving to another server | Works for apps, databases, Compose projects and one-click services. Projects that use folders of the server are refused |
| Monitoring and the tunnel | Their code is in `crates/engine`, but nothing in `work.rs` starts it yet. Each area registers its own part |
| Addresses of single deploys | They work with certificates from Caddy itself, on Podnest's own server. On a real domain they stay off until the certificate for `*.<apps domain>` is there |
| Limits on which image registries a team may use | Any team member can name any address, and Docker on the server connects to it |

Not tested: a restart of the whole server, trusted certificates on a real domain, and
`Host::run_beside` over SSH. Railpack builds do not work behind a proxy that replaces certificates.

## What you could not guess

**Work in the engine**

- Register a job with `inventory::submit!` and `Handler`, and a repeated check with `Every`. Both are in
  `crates/engine/src/work.rs`. There is no list to edit.
- A job names its handler in `payload["handler"]`. After a crash it runs again from the start, so
  first remove what the last try left behind.
- Jobs that change what is live share the group key `switch_group(service_id)`. Only one runs at a
  time. Never stop an app's container outside of it: queue the "sleep" job.
- Never hold `Db::begin_write()` while you wait for Docker or the network. Only one can be open.

**Deploys**

- The container of a deploy has the deploy's ID as its name. Its image is
  `podnest-app/<service>:<deploy>`, also for a ready-made image. So a later `latest` cannot change
  what a rollback brings back, and removing old images is safe.
- An image must come from a registry, never from what is already on the server. That could be an app
  of another team.
- A row in `deploys` keeps its own settings and env vars, sealed. A rollback uses those, not the
  ones of today.
- The port is the first of: the setting, the env var `PORT`, what the image says, 8080.
- A commit must be on the service's branch, unless the service had a ready deploy of it. Otherwise a
  commit from a stranger's fork could run with the app's secrets.
- The check of a new version runs in a small container inside the app's network, because `engine` is
  in none of them. While it runs, both versions answer to the service's name inside that network.
- The command before going live runs once for each new version, and never when going back. While
  automatic deploys are paused, a deploy with such a command stops before it, because the old version
  still uses the database. Its container is `<service>-before`. After a crash of `engine`, the next
  try waits for that container instead of starting the command again. To do something right before
  it, register a `BeforeCommand`.
- An app can bring its settings in `podnest.toml`, in its root folder. They go before the saved ones,
  for that deploy only, and rollback keeps them. Whoever can push writes this file. So it only takes
  the names in `ALLOWED` of `repo_settings`, and never raises memory or processor above what is saved.
- The setting `patch` is the text of a `git diff`. `patches` applies it to the code before
  `podnest.toml` is read. Git runs outside the code's folder, so that a `.git` folder in an upload
  cannot give it settings, which can name programs to run.
- BuildKit compares files by path, size and date. `build::pack` therefore gives each file a date made
  from its content. A fixed date brings old files back.

**Actions and API**

- The struct of an action holds the ID of the new item, so that the plan, the audit record and the
  result agree.
- The undo of a delete is an action that ends in `.restore`.
- Someone outside the team gets "not found". A member without the permission gets "forbidden".
- Settings of the whole install belong to the first team.
- `cargo fmt` does not see the files of the areas. Use `make format`.
- An app that moved to another server is still served by its old one for a day (`moved:<service>` in
  `settings`, see `areas/moves`). It keeps the version it had. `sites::live` returns it there too, so
  whoever goes through the apps of a server gets these as well.
- What keeps data stops for a move, because its data may only be in one place. The old server then has
  a copy for a day, marked `data` in `moved:<service>`. Nothing may start from that copy.
