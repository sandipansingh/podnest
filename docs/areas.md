# Areas: who builds what, and where

**There is no limit on the number of threads.** A job starts as soon as the part it needs is merged,
never because of a number. The only rule is that two threads never own the same folder or file.
Features are listed in the [roadmap](roadmap.md), and the text that starts it all is in the
[project kit](project-kit.md).

## Folder layout

| Folder | Holds |
|---|---|
| `crates/core` | IDs, errors, settings, encryption, time |
| `crates/db` | Table structure, database access, job queue |
| `crates/actions` | The one path for every change: permission, audit, undo, plan. One folder per area in `src/areas/` |
| `crates/api` | HTTP routes, one folder per area in `src/routes/` |
| `crates/engine` | Docker, builds, deploy steps, routing, repair after a restart |
| `crates/integrations` | One folder per kind of integration, one file per provider |
| `crates/server` | The program `podnest-server` with the modes `web`, `engine` and `admin` |
| `crates/cli` | The program `podnest` |
| `crates/mcp` | The MCP server. Uses the public API only |
| `dashboard` | The React dashboard, one folder per area in `src/areas/` |
| `helpers/saml` | The small TypeScript helper that runs only when SAML is on |
| `sdk`, `terraform` | TypeScript SDK; Terraform, OpenTofu and Pulumi |
| `install` | Install, update, go back, uninstall |
| `samples`, `templates`, `site` | Test apps, one-click services, public docs and landing page |
| `tests/e2e` | Tests of the whole system, one file per area |

## Shared parts

Only an Integrator changes these: `crates/core`, `crates/db`, `crates/actions` outside `src/areas/`,
the route types in `crates/api`, the interfaces in `crates/integrations/src/*/mod.rs`, `CLAUDE.md` and
the automatic checks. A thread that needs a new column asks the coordinator.

**Nothing else may become a shared list,** because every thread would wait for it. Actions, job
handlers, providers and dashboard areas are found automatically from their files. Each area writes its
own actions in `crates/actions/src/areas/<area>/`.

**Libraries:** a thread adds what it needs to its own crate's `Cargo.toml`, in alphabetical order. When
`Cargo.lock` conflicts, the Integrator generates it again instead of merging it by hand.

## What starts when

"Task" means a task of the [foundation plan](plans/foundation.md). When one is merged, everything in
its row starts at once.

| When this is merged | Start | Threads |
|---|---|---|
| Nothing, start now | A to G below | 7 |
| Tasks 1 to 3 | Foundation helpers for Tasks 7, 9, 10 and 11, and the three Integrators | 7 |
| Task 6 (API) | Login, Access, CLI and MCP, the Installer's admin commands, small jobs 24 and 25 | 13 |
| Task 7 (integration interfaces) | Small jobs 1 to 23 | 23 |
| Task 8 (dashboard shell) | Dashboard A and Dashboard B | 10 |
| Task 9 (Docker) | Databases, Servers | 4 |
| Task 12 (deploys) | Engine, Backups, Compose and import, Git and previews, Services, small jobs 26 to 40 | 30 |
| The template converter (thread C) | Template testers, one per letter group | 10 |

That is about 100 threads in all. They do not all run at the same moment, because early ones finish
and close. If an area turns out to have more separate folders, split it further.

## Start now

| Thread | Folders | Finished when |
|---|---|---|
| A. Foundation | All `crates`, `dashboard` shell, `tests/e2e`, automatic checks | The last task of the [foundation plan](plans/foundation.md) passes |
| B. Sample apps | `samples` | Next.js, Vite, Node, Python, Go, PHP and Dockerfile apps each run on their own and answer on `PORT` |
| C. Templates | `templates` | The converter runs on both collections, and the most used 50 are start-tested |
| D. Docs site | `site` | It builds, says what is planned, and claims nothing that does not work |
| E. Look | `dashboard/design` | The owner picked a logo, colors and one project page |
| F. Installer scripts | `install` | Area 2 below. The scripts are tested with a stand-in image until the real one exists |
| G. SAML helper | `helpers/saml` | It signs a person in against a test provider. Then the thread continues as area 5's SSO thread |

Thread A merges Tasks 1 to 3 first and by itself. Then it hands Tasks 7, 9, 10 and 11 to four helper
threads and continues with 4, 5, 6 and 8. The thread for Task 9 merges the `Host` interface before
anything else, because Task 11 uses it. Tasks 12 and 13 come last.

## The fourteen areas

Each area has one owner thread. **Split into** lists the threads it is divided among from the start.
The owner checks that the parts work together.

| # | Area | Folders | Split into | Finished when |
|---|---|---|---|---|
| 1 | Engine | `crates/engine/src/` `deploy`, `build`, `routes`, `repair.rs`; `crates/api/src/routes/` `services`, `deploys` | Deploys and rollback · Builds · Routing and domains · Restart cases | Checks 1 to 6, 10, 11 and 13 in the design's "Done means" pass, and each of the 16 restart cases has a test |
| 2 | Installer | `install`, `crates/server/src/admin`, `crates/api/src/routes/system` | Thread F · Admin commands and updates (after Task 6) | A clean Ubuntu 22.04, 24.04 and Debian 12 install, update, go back and uninstall by script |
| 3 | Dashboard A | `dashboard/src/areas/` `projects`, `deploys`, `logs`, `domains`, `map` | One thread per folder | A person can go from sign-in to a live site without the docs |
| 4 | Dashboard B | `dashboard/src/areas/` `teams`, `databases`, `backups`, `servers`, `settings` | One thread per folder | Every built route of these areas has a screen |
| 5 | Login | `crates/api/src/routes/auth/` `password`, `passkeys`, `sso`, `scim`, `gate`; `helpers/saml` | Password, passkeys and two-factor · SSO (thread G) · SCIM · Login gate | Sign-in, passkeys, OIDC, SAML and SCIM work against test providers |
| 6 | Access | `crates/api/src/routes/` `teams`, `audit`, `plans`, `keys`, `settings` | Teams, roles and limits · Audit and undo · Plans · Keys · Settings and branding | A Member cannot do any Admin action, tested on every route |
| 7 | Databases | `crates/engine/src/databases`, `crates/integrations/src/databases`, `crates/api/src/routes/databases` | One thread, plus small jobs 1 to 5 | Every engine starts, answers, keeps its data after a restart, and changes its password |
| 8 | Backups | `crates/engine/src/backups`, `crates/integrations/src/backup_stores`, `crates/api/src/routes/backups` | Backup and restore · Automatic checks and rollback with the database | A backup is made, restored and checked for every engine, and a rollback can include the database |
| 9 | Compose and import | `crates/engine/src/compose`, `crates/api/src/routes/` `projects`, `imports` | Compose · Projects and environments · Dokploy import · Coolify import | A sample Dokploy export and a sample Coolify install move over |
| 10 | Git and previews | `crates/api/src/routes/` `git`, `hooks`, `previews`; `crates/integrations/src/git` | GitHub and hooks · Builds on GitHub · Previews | A push and a pull request deploy from GitHub, and from a stand-in for every other host |
| 11 | Servers | `crates/engine/src/` `servers`, `tunnel`, `monitoring`; `crates/integrations/src/clouds`; `crates/api/src/routes/` `servers`, `notifications` | SSH and several servers · Cloudflare Tunnel · Monitoring, uptime and alerts | An app deploys to a second machine over SSH, and a lost server is reported |
| 12 | CLI and MCP | `crates/cli`, `crates/mcp` | CLI · MCP | `up`, `dev` and `doctor` work, and an AI cannot make a risky change without approval |
| 13 | Services | `templates`, `crates/engine/src/templates`, `crates/api/src/routes/templates` | Install and safe updates · Export to Compose · Template testers | An update that breaks a service goes back by itself, and an exported project runs with plain Docker Compose |
| 14 | Integrator | The shared parts | One per lane, see "Merging" | Main passes all tests after each batch |

"Checks" are the numbered list under "Done means" in the [design](design.md).

## Small jobs

One thread each. Each owns only its own files and closes when its work is merged.

**After Task 7, in `crates/integrations/src/`.** Each provider is one file with a test against a
stand-in, labelled "experimental" until tried with a real account.

| # | Folder | Providers |
|---|---|---|
| 1 | `databases` | MySQL, MariaDB |
| 2 | `databases` | MongoDB |
| 3 | `databases` | Redis, Valkey, KeyDB, Dragonfly |
| 4 | `databases` | ClickHouse |
| 5 | `databases` | libSQL, SQLite |
| 6 | `notifications` | Email, Resend |
| 7 | `notifications` | Slack, Discord, Telegram |
| 8 | `notifications` | Teams, Mattermost, Lark |
| 9 | `notifications` | Ntfy, Gotify, Pushover |
| 10 | `dns` | Route 53, DigitalOcean |
| 11 | `dns` | OVHcloud, Porkbun, Infomaniak |
| 12 | `secret_stores` | Infisical, Doppler, Phase |
| 13 | `secret_stores` | AWS Secrets Manager, AWS Parameter Store |
| 14 | `secret_stores` | Azure Key Vault, Scaleway |
| 15 | `log_sinks` | OpenTelemetry, Prometheus |
| 16 | `log_sinks` | Axiom, New Relic, CloudWatch, own Fluent Bit settings |
| 17 | `git` | GitLab, Bitbucket |
| 18 | `git` | Gitea, Forgejo, Azure DevOps |
| 19 | `backup_stores` | S3 and storage that works like it |
| 20 | `backup_stores` | SFTP, WebDAV |
| 21 | `clouds` | DigitalOcean, Vultr, Hostinger |
| 22 | `sign_in` | Google, GitHub, Microsoft |
| 23 | `sign_in` | GitLab, Bitbucket, Discord, Infomaniak |

**After Task 6.**

| # | Folder | Job |
|---|---|---|
| 24 | `sdk` | TypeScript SDK, made from the API description |
| 25 | `terraform` | Terraform, OpenTofu and Pulumi |

**After Task 12, each in its own folder `crates/engine/src/<name>/`.**

| # | Name | Job |
|---|---|---|
| 26 | `crons` | Cron jobs in apps, Compose services and on servers |
| 27 | `request_logs` | Request logs and visitor analytics |
| 28 | `inspect` | Containers, images, volumes, file browser, web terminal |
| 29 | `site_rules` | Own certificates, password protection, headers, IP rules, maintenance and error pages |
| 30 | `buildpacks` | Nixpacks, Heroku and Paketo buildpacks |
| 31 | `repo_settings` | Settings as a file in the repo |
| 32 | `assistant` | AI assistant with the user's own key |
| 33 | `server_safety` | Firewall, Fail2ban, SSH settings, system updates, CrowdSec, image scans |
| 34 | `move` | Move an app between servers |
| 35 | `patches` | File patches at build time |
| 36 | `sandboxes` | Sandboxes |
| 37 | `spread` | One app on several servers with shared traffic |
| 38 | `swarm` | Docker Swarm stacks and high availability |
| 39 | `gpu` | GPU apps |
| 40 | `ci_runners` | GitHub Actions jobs on the user's own servers |

A job that also needs a screen adds its own folder in `dashboard/src/areas/`.

## Merging

Merging decides how fast all these threads count, so it runs in three lanes side by side, each with
its own Integrator:

| Lane | Folders |
|---|---|
| Core | `crates`, except the folders below, plus `install`, `helpers`, `tests` |
| Screens | `dashboard`, `site` |
| Add-ons | `crates/integrations`, `crates/cli`, `crates/mcp`, `templates`, `samples`, `sdk`, `terraform` |

1. An Integrator puts all finished pull requests of its lane on one branch named `batch/<lane>-<number>`,
   made from the newest `main`, and pushes it. Foundation's pull requests go first, each as its own batch.
2. GitHub runs all tests on that branch. If they pass, the batch goes into `main`. If they fail, split
   the batch to find the cause.
3. If another lane merged meanwhile, bring in the newest `main` and run `make check` again before
   merging.
4. The Core Integrator also runs `make check && make e2e` on `main` every hour, on its own machine.
5. If finished pull requests wait longer than an hour, add an Integrator to that lane and divide its
   folders. Do not slow the other threads down.
6. If `main` is broken, only the fix may be merged. Everyone else keeps working on their branches.

**Test minutes on GitHub are limited while the repository is private.** The free plan includes $12 of
machine time a month, about 2,000 minutes. So GitHub runs only `make quick` on a pull request and
keeps the full tests for `batch/*` branches. Threads run `make check` on their own machines, which
costs nothing extra. If the minutes run out, Integrators run the same commands on their own machines
and paste the result in the pull request.
