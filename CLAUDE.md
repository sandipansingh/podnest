# Podnest

An open source, self-hosted deployment platform in the class of Dokploy, Coolify and Vercel. Every
feature is free. The server is Rust, the dashboard is React.

## Read first

1. [docs/areas.md](docs/areas.md): which folders your thread owns.
2. [docs/design.md](docs/design.md): how it works, and the rules behind it.
3. [docs/roadmap.md](docs/roadmap.md): what is in the beta, and the dates.

They win over your own assumptions. [docs/data-model.md](docs/data-model.md) and
[docs/api.md](docs/api.md) are the shared base.

## Commands

`make dev` and `make api` say "not built yet" until the later tasks of the
[foundation plan](docs/plans/foundation.md) are merged.

| Command | Does |
|---|---|
| `make setup` | Installs what the other commands need |
| `make dev` | Runs `web`, `engine`, Caddy and the dashboard on this machine |
| `make check` | Format, lint and all tests on SQLite and PostgreSQL. Run it before every pull request |
| `make quick` | Only format and shared-folder checks, in seconds |
| `make format` | Formats all code. `cargo fmt` misses the areas' files |
| `make test` | Only the tests. For one part: `scripts/test.sh -p podnest-db` |
| `make e2e` | Tests of the whole system, with real Docker and a real browser |
| `make api` | Writes the API description the dashboard uses |

Tests need Docker. If it is not running on your machine, start `dockerd` in the background first.

## Rules

- **Your folders only.** Ask the coordinator for changes elsewhere. The shared parts are listed in
  `docs/areas.md`, and only an Integrator changes them. Never create a new list that every area must
  edit.
- **`web` never gets Docker.** It faces the internet.
- **Every change goes through `podnest_actions::run`.** It checks the permission, writes the audit
  record and saves how to undo it. A test fails if a route skips it.
- **Both databases.** Code works on SQLite and PostgreSQL, and tests use `db::testing::both`.
- **No Redis.** Hot data stays in memory, jobs in the database, load balancing in Caddy.
- **Never log a secret.** Use the `Secret` type.
- **Light by default.** What is switched off uses no memory.
- **Reuse with credit.** Coolify, Dokploy (outside `/proprietary`) and Dokploy's templates are
  allowed. Add a row to `THIRD_PARTY.md` in the same pull request. Never open a Dokploy
  `/proprietary` folder.
- **No paid features, license keys or telemetry.**
- **Scope is locked.** New ideas go in `docs/later.md`.

## Working

- Write the test first. Look up a library's current docs before using it.
- Small pull requests, several a day, titled `[area] what changed`.
- Commit and push often. Unpushed work can be lost.
- Never force-push `main`, and never delete someone else's branch.
- Before saying something is done, run `make check` and paste its summary lines. If something fails
  or was not tested, say so.
- Text that people read is plain, short English.
