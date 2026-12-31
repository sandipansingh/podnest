# Status: where the work stands

Last refreshed: **31 December 2026, 11:31 IST (06:01 UTC)**, at `main` 9a324c51.
It is refreshed about every 3 hours while work is running. If this copy is old, look for an open pull
request titled `[docs] status`: it holds a newer one. GitHub always wins over this page.

> **Only one Claude account may merge at a time.** Two accounts can build on their own branches, but if
> both merge, they test against a `main` that moves under them. Before you merge, check that nobody has
> pushed to a `batch/*` branch or to `main` in the last hour, or ask the owner.

## Start here

1. Read [CLAUDE.md](../CLAUDE.md), [areas.md](areas.md), [design.md](design.md) and
   [roadmap.md](roadmap.md). They hold the rules, who owns which folder, how it works, and the scope.
2. Read [handover.md](handover.md) for what the code does not tell you about the engine. Its list "What
   is not finished" is older than this page.
3. Run `make setup`, start Docker, then `make check`. A full check needs about 45 GB of free disk.
4. Ask the owner for the **private pack**. It holds work that is not on GitHub, open review findings and
   the project's notes. This repository is public, so they are not here.
5. Take the first open point under "What to do next".

**Dates:** features stop on the evening of 3 January 2027, the public beta is on 4 January, 5 January is
spare. On 31 December the owner decided that nothing is left out: what is not proven safe by 3 January
goes into v1, and is shown as planned until then.

## What works in `main`

| Area | Works |
|---|---|
| Deploys | From a public or private Git repository, a ready image or a local folder (`podnest up`). Railpack or a Dockerfile, a command before going live, settings in `podnest.toml`, file patches, rollback, repair after a restart (16 cases tested) |
| Git | Deploys on a push from 7 Git hosts, connecting GitHub in a few clicks, previews of pull requests, deploy hooks |
| Domains | Own domains with proof of ownership and DNS checks, HTTPS, Cloudflare Tunnel, password, IP rules, headers, maintenance and error pages, login gate |
| Data | PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse, libSQL. Encrypted backups and restores of databases, to a folder, S3, SFTP or WebDAV |
| Compose | Docker Compose projects from Git or pasted in, through the API. Export of a project to plain Compose files is built, but has no route yet |
| Projects | Environments, shared variables, tags, copying, moving between environments, a map, import from Dokploy and Coolify |
| Servers | Several servers over SSH, renting one at a cloud, monitoring, alerts, usage, firewall for apps and builds, safety settings for other servers |
| People | Passwords, passkeys, two-factor codes, sign-in with Google, GitHub and others, OIDC, SAML, SCIM, teams, own roles, limits, API keys, invites |
| Control | Audit log, undo, bin, plans that a person approves, MCP server for AI apps |
| Tools | CLI (`up`, `dev`, `doctor`, `mcp`), TypeScript SDK, Terraform, OpenTofu and Pulumi |
| Running it | Installer, updates that go back by themselves, release image, moving from SQLite to PostgreSQL, scheduled jobs in apps, log targets, request logs and visitor counts |

It runs on a real ARM64 server with two apps, and has been updated there twice without downtime.
**Everything that talks to an outside service is experimental:** it was tested against stand-ins, not
with real accounts.

## In review

All branches start with `claude/project-thread-`; the table gives the end. "In batch" means that an
Integrator has already joined it and is testing it.

| Batch branch | Holds | State |
|---|---|---|
| `batch/engine-8` (PR 192) | 107, 135, 162, 166, 167, 169, 172, 173, 176, 181, 182, 183 | The full run on GitHub **failed**, because a database did not start within a minute. Last local tests are running |
| `batch/screens-19` | `engine-8` and 195 | Lands right after 192. Browser tests passed. Every other dashboard page waits for it |
| `batch/core-25` | `engine-8`, 175, 186, 193, safe behaviour on a full disk, stricter rights for scheduled jobs | Being tested |
| Next engine batch | 129, 184, 190, 194 | Being joined |

| PR | Branch | What | Review | Where |
|---|---|---|---|---|
| 107 | `gcy1es` | Screens for domains, login gate and tunnel | Done | In batch |
| 129 | `jnp2t6` | Compose: rights, limits, and its dashboard pages | Server part cleared. Server tests running | Next |
| 135 | `bm92wu` | Check backups by restoring them | Cleared | In batch |
| 162 | `odgj49` | Volumes, stop and start, usage of apps | Cleared, except the read-only usage route | In batch |
| 165 | `fivuzq` | One message for an app that keeps crashing | Not a safety part | One newer commit is not in a batch |
| 166 | `i8u4zs` | Sign-in with Google, GitHub and others: screens | Cleared | In batch |
| 167 | `cpalsg` | Install and update one-click services | Reviewed | In batch |
| 169 | `55mtsm` | Choose where an app's log goes | Not a safety part | In batch |
| 170 | `klut1f` | Podnest's own backup, and a lost server | Cleared | After `engine-8` |
| 172 | `tvffq7` | Switch a lost tunnel off from the terminal | Cleared | In batch |
| 173 | `alhsu6` | Scan images for known holes | Reviewed, changes made | In batch |
| 174 | `z39max` | Containers, files, web terminal | Changes made, second look open | Not in a batch |
| 175 | `wnjla3` | Export and import a project | Cleared | In batch |
| 176 | `xn9psl` | Where images may be downloaded from | Reviewed | In batch |
| 178 | `rmoudh` | Build apps on GitHub | **Changes asked for.** Do not merge before a new review | Not in a batch |
| 181 | `t8rnur` | Connect an AI app | Reviewed by the Integrator | In batch |
| 182 | `16sz8b` | Find containers by their exact name | Reviewed by the Integrator | In batch |
| 183 | `4w3vae` | GitHub Actions jobs on own servers | Reviewed by the Integrator | In batch |
| 184 | `isg62a` | Visitors' address behind Cloudflare, fewer lost requests | Cleared | Next |
| 185 | `mgfeyu` | Page for previews | Open | Waits for the new look |
| 186 | `m5hhxn` | Empty the bin every hour | Cleared | In batch |
| 187 | `n1d0w2` | Deploy on a tag or for chosen folders | Cleared. Run `make api` after joining | Ready |
| 188 | `ju87s6` | Passwords in broken Git addresses | Open | Ready to look at |
| 189 | `otjes7` | Own certificates | Findings fixed, being tested with the newest `main` | Not in a batch |
| 190 | `h270w9` | Firewall for other servers | Cleared | Next |
| 193 | `fq6un4` | Start-test templates on GitHub | Open | In batch |
| 194 | `6k3md5` | Database passwords out of command arguments | Cleared | Next. 135 must take its new type |
| 195 | `v7jybj` | The new look and the project page | Reviewed, look approved by the owner | In batch |
| 196 | `ht9a3f` | Import Compose stacks and domains from Coolify and Dokploy | Second look asked for | Touches the same files as 175: one merges first |
| 198 | `x7l5nb` | Move an app without volumes to another server | Changes made, second look open | New |

**Finished, pushed, but without a pull request:** `5ss40h` (alerts to Slack, Discord and Telegram) and
`zqznbt` (secrets from Azure Key Vault and Scaleway). Both need the experimental label and an Add-ons
review.

## What is left

**Built or nearly built, not on GitHub yet.** The private pack has the code and its state.

| What | Waits for |
|---|---|
| Wildcard certificate, then an own address for each deploy that sleeps and wakes up | 184, a safety review |
| Rollback that includes the database | 135, a second review |
| Backups of volumes | 170 |
| Check and copies of Podnest's own SQLite database | 170 |
| PostgreSQL that refuses unencrypted connections, tunnels to databases on other servers | 194 |
| AI assistant with the user's own key | 181 |
| Copying Compose projects | 175, a review |
| SQLite as a database type: the engine part | 194, a review |
| Own secrets for each one-click install | 167 |
| Pages for copying, tags, export and import | 175, the new look |
| Settings page for tags and folders | 187 |
| GPU apps | 183, a second review |

**Being built:** moving databases, Compose projects and apps with volumes between servers (after 198),
one app on several servers (`vrlxez`), sandboxes (`cjsa4q`, waits for a review), buildpacks (Nixpacks,
Heroku, Paketo), Docker Swarm, connections to image registries and AI providers, firewall and SSH
settings for Podnest's own server, CrowdSec, scheduled jobs and a terminal on a server, the docs, the
new sign-in page.

**Not started, or no owner seen:**

- The masked copy of the database for previews, and previews of a branch.
- Deploys that undo themselves when visitors' errors jump. `request_logs.deploy_id` was made for it.
- Export to Compose needs its route.
- The new look on every page except the projects and the project page.
- Most templates: 956 are converted, 440 have a test result. Only tested ones may be listed.

## Known gaps

- Volumes of apps are in no backup.
- Not tried on a real server: a restart, trusted certificates on a real domain, Ubuntu 22.04, Debian 12.
- Five tests in `server_safety.rs` need Debian's package server, which many cloud machines block. The
  Dragonfly, libSQL and Railpack tests are ignored by default. Run all of them before the beta.
- Visitors over IPv6 are refused by an app with IP rules.
- Changing a site can still lose a rare request on a busy server.
- No full run on GitHub has passed for the newest batches yet. The Integrators' own runs did pass for
  `main`: 1,817 Rust tests and 109 browser tests, with 5 that could not start there.
- The release workflow has never run. Publishing needs the owner's yes.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. Land `batch/engine-8` (192), then `batch/screens-19`, then `batch/core-25`.
2. Land 194, 184, 190, 129, 187, 188, and the last commit of 165. Then 170, 189 and 196.
3. Get second reviews for 174 and 178.
4. Open the pull requests that waited, in the order of the table above.
5. Give every dashboard page the new look. The parts are in `dashboard/src/ui`.
6. Start what has no owner, first the "Must have at launch" rows of the [roadmap](roadmap.md).
7. Finish the docs, and test the installer on Ubuntu 22.04, 24.04 and Debian 12.
8. After the feature stop: run every ignored test, the 15 checks under "Done means" in the
   [design](design.md), switch off what fails, then ask the owner before publishing.

## How lanes, reviews and merges work

- An **Integrator** joins finished pull requests on `batch/<lane>-<number>`, runs `make check` and
  `make e2e`, and merges. The lanes are Core, Engine, Screens and Add-ons. See "Merging" in
  [areas.md](areas.md).
- Say "merging next" before the last check, and "main is free" after it, or two batches collide.
- GitHub runs only the quick checks on a pull request, and everything on `batch/*`.
- Sign-in, roles, secrets and anything that touches Docker needs a review by someone who did not write it.
- Only an Integrator changes the shared parts. If `Cargo.lock` or `openapi.json` conflicts, make it again
  (`cargo metadata`, `make api`) instead of merging it by hand.
- A feature that fails its own test is switched off and listed as planned. Never fake one.
