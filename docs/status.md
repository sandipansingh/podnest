# Status: where the work stands

Last refreshed: **31 December 2026, 17:41 IST (12:11 UTC)**, at `main` 944dd0fc.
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
| Deploys | From a public or private Git repository, a ready image or a local folder (`podnest up`). Railpack or a Dockerfile, on the server or on GitHub's machines, private images from a registry, a command before going live, settings in `podnest.toml`, file patches, rollback, also together with the database, repair after a restart (16 cases tested) |
| Git | Deploys on a push from 7 Git hosts, on a new tag or only for chosen folders, with the result shown at the Git host. Connecting GitHub in a few clicks, previews of pull requests, deploy hooks |
| Domains | Own domains with proof of ownership and DNS checks, HTTPS, own certificates, Cloudflare Tunnel, password, IP rules, headers, maintenance and error pages, login gate |
| Data | PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse, libSQL and SQLite, with tunnels to them. Encrypted backups and restores of databases, to a folder, S3, SFTP or WebDAV, checked by restoring them. Podnest also backs itself up, and one command brings a lost server back |
| Apps | Volumes, stop, start and restart, usage, a look at files and a terminal in the container, graphics cards, moving an app without volumes to another server |
| Compose | Docker Compose projects from Git or pasted in, with pages. Export of a project to plain Compose files |
| One-click | 782 templates that passed a start test. Install and update, which goes back by itself if it fails, with new passwords for every install |
| Projects | Environments, shared variables, tags, copying (also Compose projects), moving between environments, a map, export to a file and import of it, import from Dokploy and Coolify with their Compose projects and empty volumes |
| Servers | Several servers over SSH, renting one at a cloud, monitoring, alerts (also to Slack, Discord and Telegram), usage, a firewall for apps and builds on every server, firewall, SSH and update settings for every server, also Podnest's own, scans of images for known holes, GitHub Actions jobs on own servers |
| People | Passwords, passkeys, two-factor codes, sign-in with Google, GitHub and others, OIDC, SAML, SCIM, teams, own roles, limits, API keys, invites |
| Control | Audit log, undo, a bin that empties itself after 7 days, plans that a person approves, MCP server for AI apps, an AI assistant with your own key |
| Connections | Git, DNS, clouds, log targets, image registries, AI providers, secrets from outside stores (Azure and Scaleway are the newest) |
| Tools | CLI (`up`, `dev`, `doctor`, `mcp`), TypeScript SDK, Terraform, OpenTofu and Pulumi |
| Running it | Installer with one line and no questions, changing Podnest's own addresses later, updates that go back by themselves, release image, moving from SQLite to PostgreSQL, scheduled jobs in apps, log targets, request logs and visitor counts, safe behaviour on a full disk |
| Look | The approved look on all pages, and a sign-in page of our own |
| Website | [podnest.dev](https://podnest.dev) is live in its own layout, with docs. Every merge that changes `site/` goes live by itself. The install line and `podnest.dev/install.sh` are being switched on |

It runs on a real ARM64 server with two apps, now as 0.1.4, with real domains and Let's Encrypt
certificates, directly and behind Cloudflare. A push to a
real GitHub repository was live there 8 seconds later. **Everything else that talks to an outside service is
experimental:** it was tested against stand-ins, not with real accounts.

## In review

All branches start with `claude/project-thread-`; the table gives the end. "In batch" means that an
Integrator has already joined it and is testing it.

| Batch branch | Holds | State |
|---|---|---|
| `batch/work-12` (PR 285) | 203, 204, 219, 227, 230, 231, 236, 261 | GitHub's full check runs once more, no part has failed. **Next to land** |
| `batch/core-31` | 272, 286, an earlier copy of this page, the command line on Windows | Full check runs. Right after batch 12, with version 0.1.5-preview.2 |
| `batch/work-14` | 247, 257, 265, 268, 275 and env vars from secret stores, on top of batch 12 | Full check runs. After core-31 |

| PR | Branch | What | Review | Next |
|---|---|---|---|---|
| 203 | `vrlxez` | One app on several servers | Cleared | In batch 12 |
| 204 | `odgj49` | An own address for each version, sleeping ones wake up | Cleared | In batch 12 |
| 219 | `isg62a` | One certificate for all addresses below the apps domain | Cleared | In batch 12 |
| 227 | `klut1f` | Backups of volumes, and restoring into another service | Cleared | In batch 12 |
| 230 | `x7l5nb` | Move services with their data to another server | Cleared | In batch 12 |
| 231 | `i8u4zs` | Pages for backups of volumes | Screens, draft | In batch 12, only together with 227 |
| 236 | `rpdila` | Build with Nixpacks, Heroku and Paketo | Cleared | In batch 12 |
| 247 | `cjsa4q` | Sandboxes for code nobody checked | Cleared | In work-14 |
| 257 | `jnp2t6` | Compose: private images, updates without a stop, scheduled jobs | Cleared | In work-14 |
| 261 | `alhsu6` | CrowdSec, and scheduled commands on a server | Cleared | In batch 12 |
| 265 | `z39max` | A terminal on a server itself | Cleared | In work-14 |
| 268 | `6k3md5` | Databases take a chosen image from its registry | Cleared | In work-14 |
| 271 | `sd55fm` | Page for env vars from a secret store | Screens | After work-14 |
| 272 | `t8rnur` | The assistant uses a saved AI connection | Cleared | In core-31 |
| 275 | `bm92wu` | Going back with a SQLite file | Cleared | In work-14 |
| 279 | `4v122v` | Private base images in a Dockerfile, choosing the registry | Cleared by reading | Its author runs tests again |
| 281 | `mgfeyu` | A preview for every branch | Cleared by reading, not its page | Two red tests on an older commit are not explained |
| 284 | `4w3vae` | Ready downloads of the command line | Not ready | After core-31. The owner said yes to publishing |
| 286 | `tvffq7` | Stay under 150 MB of memory in use too | Core reads it | In core-31, at its newest commit |
| 287 | `sreutt` | A lost file no longer leaves a dead page | Screens | Before the second preview |

**One joining change in batch 12 needs a second reader:** 53ebc5e2 (4 files).

**Pushed and not finished:** `5gd05n` (Docker Swarm: built, switched off, passes on three test servers,
needs a review and a pull request), `06k3x9` (buttons with the color of what they do).

## What is left

**Built or nearly built, not on GitHub yet.** The private pack has the code and its state.

| What | Waits for |
|---|---|
| Ports, config files, server folders and Docker options of apps (cleared), with their pages | 230, 268, and 271 for the pages |
| DNS records for people's domains, made by Podnest | 219, a second look |
| Alert when a deploy fails, then deploys that undo themselves (cleared) | 204 |
| Masked copy of the database for previews | 227, 281, a review |
| Imported apps keep Nixpacks, Heroku and Paketo (reviewed) | 236 |
| Button in the dashboard for moving to another server | 230 |
| Link to the own address of each version | 204. The Screens Integrator has it ready |
| Check and copies of Podnest's own SQLite database (reviewed) | Nothing. Core lands it |

**Still to do:**

- Swarm needs a review by the Docker thread. Podnest's own server firewall must let its encrypted traffic
  through before it can be switched on.
- Templates: all 948 have a result. 782 work, 78 do not, and 88 were not tested, mostly because they want
  control over the server. Only those that work are listed.
- Trials with real accounts of outside services. GitHub is being tried now.

## Known gaps

- Volumes are in no backup until 227 lands.
- Graphics cards were never tried with a real card.
- Not tried on a real server: a restart, a tunnel, a certificate over DNS, a second server.
  Ubuntu 22.04, 24.04 and Debian 12 passed as played servers in containers.
- Five tests in `server_safety.rs` need Debian's package server, which many cloud machines block. The
  Dragonfly, libSQL and Railpack tests are ignored by default. Run all of them before the beta.
- Visitors over IPv6 are refused by an app with IP rules.
- Changing a site can still lose a rare request on a busy server.
- GitHub's full run works now. It takes about 24 minutes. The label `full check` on a pull
  request runs it there. Read each failure, it can be real.
- The first public preview, **0.1.5-preview.1**, is published for Intel and ARM, and three fresh servers
  installed it with one line. Known fault: after some use it can take about 170 MB, not 150. 286 fixes it.
- The owner said yes to previews until the beta, and to ready downloads of the command line with them. The
  beta release itself needs its own yes.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. Land batch 12 (PR 285), then 287, then `batch/core-31` with version 0.1.5-preview.2.
2. Publish the second preview from exactly that commit, and update the test server to it.
3. Check that `podnest.dev/install.sh` serves the published script, then add the docs for the early preview.
4. Land `batch/work-14`, then 271, 279 and 281.
5. Open the pull requests that waited for batch 12: see the table above. Review Swarm.
6. Finish 284, and publish the downloads.
7. Finish the tests on real domains (wildcard, tunnel) and with GitHub (a build on GitHub's machines).
8. Keep the docs and `site/src/data/features.json` in step with what lands.
9. After the feature stop: run every ignored test, the 15 checks under "Done means" in the
   [design](design.md), switch off what fails, then ask the owner before the beta release.

## How lanes, reviews and merges work

- An **Integrator** joins finished pull requests on `batch/<lane>-<number>`, runs `make check` and
  `make e2e`, and merges. The lanes are Core, Engine, Screens and Add-ons. See "Merging" in
  [areas.md](areas.md).
- Say "merging next" before the last check, and "main is free" after it, or two batches collide.
- GitHub runs only the quick checks on a pull request, and everything on `batch/*` or with the label
  `full check`. Pull requests that touch only `site/` go straight into `main`.
- Sign-in, roles, secrets and anything that touches Docker needs a review by someone who did not write it.
- Only an Integrator changes the shared parts. If `Cargo.lock` or `openapi.json` conflicts, make it again
  (`cargo metadata`, `make api`) instead of merging it by hand.
- A feature that fails its own test is switched off and listed as planned. Never fake one.
