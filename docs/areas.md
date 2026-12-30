# Areas: who builds what, and where

One thread owns each area and works only in its folders. Thread names match the
[project kit](project-kit.md). Features are listed in the [roadmap](roadmap.md).

## Folder layout

| Folder | Holds |
|---|---|
| `crates/core` | IDs, errors, settings, encryption, time |
| `crates/db` | Table structure, database access, job queue |
| `crates/actions` | The one path for every change: permission, audit, undo, plan |
| `crates/api` | HTTP routes, one folder per area in `src/routes/` |
| `crates/engine` | Docker, builds, deploy steps, routing, repair after a restart |
| `crates/integrations` | One folder per kind of integration, one file per provider |
| `crates/server` | The program `podnest-server` with the modes `web`, `engine` and `admin` |
| `crates/cli` | The program `podnest` |
| `crates/mcp` | The MCP server. Uses the public API only |
| `dashboard` | The React dashboard, one folder per area in `src/areas/` |
| `helpers/saml` | The small TypeScript helper that runs only when SAML is on |
| `install` | Install, update, go back, uninstall |
| `samples`, `templates`, `site` | Test apps, one-click services, public docs and landing page |
| `tests/e2e` | Tests of the whole system, one file per area |

**Shared, changed only by the Integrator:** `crates/core`, `crates/db`, `crates/actions`, the route
types in `crates/api`, the interfaces in `crates/integrations/src/*/mod.rs`, `Cargo.toml` and
`Cargo.lock`, `CLAUDE.md` and the automatic checks. A thread that needs a new library or column asks
the coordinator.

## 31 December: five threads

| Thread | Folders | Finished when |
|---|---|---|
| A. Foundation | All `crates`, `dashboard` shell, `tests/e2e`, automatic checks | The last task of the [foundation plan](plans/foundation.md) passes |
| B. Sample apps | `samples` | Next.js, Vite, Node, Python, Go, PHP and Dockerfile apps each run on their own and answer on `PORT` |
| C. Templates | `templates` | The converter runs on both collections, and the most used 50 are start-tested |
| D. Docs site | `site` | It builds, says what is planned, and claims nothing that does not work |
| E. Look | `dashboard/design` | The owner picked a logo, colors and one project page |

## From 1 January: fourteen threads

| # | Thread | Folders | Finished when |
|---|---|---|---|
| 1 | Engine | `crates/engine` (except `backups`, `servers`) | Checks 1 to 6, 10, 11 and 13 in the design's "Done means" pass, and each of the 16 restart cases has a test |
| 2 | Installer | `install`, `crates/server/src/admin` | A clean Ubuntu 22.04, 24.04 and Debian 12 install, update, go back and uninstall by script |
| 3 | Dashboard A | `dashboard/src/areas/` `projects`, `deploys`, `logs`, `domains`, `map` | A person can go from sign-in to a live site without the docs |
| 4 | Dashboard B | `dashboard/src/areas/` `teams`, `databases`, `backups`, `servers`, `settings` | Every built route of these areas has a screen |
| 5 | Login | `crates/api/src/routes/auth`, `helpers/saml` | Sign-in, passkeys, OIDC, SAML and SCIM work against test providers |
| 6 | Access | `crates/api/src/routes/` `teams`, `audit`, `plans`, `keys` | A Member cannot do any Admin action, tested on every route |
| 7 | Databases | `crates/engine/src/databases`, `crates/integrations/src/databases` | Every engine starts, answers, keeps its data after a restart, and changes its password |
| 8 | Backups | `crates/engine/src/backups`, `crates/integrations/src/backup_stores` | A backup is made, restored and checked for every engine, and a rollback can include the database |
| 9 | Compose and import | `crates/engine/src/compose`, `crates/api/src/routes/` `projects`, `imports` | A sample Dokploy export and a sample Coolify install move over |
| 10 | Git and previews | `crates/api/src/routes/` `git`, `hooks`, `previews`, `crates/integrations/src/git` | A push and a pull request deploy from GitHub, and from a stand-in for every other host |
| 11 | Servers | `crates/engine/src/servers`, `crates/integrations/src/clouds`, `crates/api/src/routes/servers` | An app deploys to a second machine over SSH, and a lost server is reported |
| 12 | CLI and MCP | `crates/cli`, `crates/mcp` | `up`, `dev` and `doctor` work, and an AI cannot make a risky change without approval |
| 13 | Services | `templates`, `crates/engine/src/templates`, `crates/api/src/routes/templates` | An update that breaks a service goes back by itself, and an exported project runs with plain Docker Compose |
| 14 | Integrator | The shared parts | Main passes all tests after each batch |

"Checks" are the numbered list under "Done means" in the [design](design.md).

## Later on: up to thirty

Small jobs that each add one file next to the others: a database type, notification app, DNS
provider, secret store, log destination, sign-in provider, Git host or cloud provider. Also the SDK,
Terraform and more templates.
