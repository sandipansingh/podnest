# Status: where the work stands

Last refreshed: **31 December 2026, 20:41 IST (15:11 UTC)**, at `main` d95251d4.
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
| Deploys | From a public or private Git repository, a ready image or a local folder (`podnest up`). Railpack, a Dockerfile, Nixpacks, Heroku's or Paketo's buildpacks, on the server or on GitHub's machines, private images from a registry, also as the base of a Dockerfile, a command before going live, settings in `podnest.toml`, file patches, rollback, also together with the database (SQLite too), repair after a restart (16 cases tested). Every version has its own address, and old ones sleep until somebody visits |
| Git | Deploys on a push from 7 Git hosts, on a new tag or only for chosen folders, with the result shown at the Git host. Connecting GitHub in a few clicks, previews of pull requests, deploy hooks |
| Domains | Own domains with proof of ownership and DNS checks, HTTPS, own certificates, one certificate for all addresses below the apps domain, Cloudflare Tunnel, password, IP rules, headers, maintenance and error pages, login gate |
| Data | PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse, libSQL and SQLite, with tunnels to them. Encrypted backups and restores of databases and volumes, also into another service, to a folder, S3, SFTP or WebDAV, checked by restoring them. Podnest also backs itself up, and one command brings a lost server back |
| Apps | Volumes, stop, start and restart, usage, a look at files and a terminal in the container, graphics cards, sandboxes for code nobody checked (off by default) |
| Compose | Docker Compose projects from Git or pasted in, with pages, private images, scheduled jobs, and updates without a stop for pages that keep no data. Export of a project to plain Compose files |
| One-click | 782 templates that passed a start test. Install and update, which goes back by itself if it fails, with new passwords for every install |
| Projects | Environments, shared variables, tags, copying (also Compose projects), moving between environments, a map, export to a file and import of it, import from Dokploy and Coolify with their Compose projects and empty volumes |
| Servers | Several servers over SSH, one app on several of them, moving services with their data (its button is in review), CrowdSec, scheduled commands on a server, renting one at a cloud, monitoring, alerts (also to Slack, Discord and Telegram), usage, a firewall for apps and builds on every server, firewall, SSH and update settings for every server, also Podnest's own, scans of images for known holes, GitHub Actions jobs on own servers, a terminal on a server itself (off by default) |
| People | Passwords, passkeys, two-factor codes, sign-in with Google, GitHub and others, OIDC, SAML, SCIM, teams, own roles, limits, API keys, invites |
| Control | Audit log, undo, a bin that empties itself after 7 days, plans that a person approves, MCP server for AI apps, an AI assistant with your own key or a saved connection |
| Connections | Git, DNS, clouds, log targets, image registries, AI providers, secrets from outside stores, which env vars of apps and Compose projects can point to |
| Tools | CLI (`up`, `dev`, `doctor`, `mcp`) with ready downloads for macOS, Linux and Windows, TypeScript SDK, Terraform, OpenTofu and Pulumi |
| Running it | Installer with one line and no questions, changing Podnest's own addresses later, updates that go back by themselves, release image, moving from SQLite to PostgreSQL, scheduled jobs in apps, log targets, request logs and visitor counts, safe behaviour on a full disk |
| Look | The approved look on all pages, and a sign-in page of our own |
| Website | [podnest.dev](https://podnest.dev) is live in its own layout, with docs. Every merge that changes `site/` goes live by itself. The line `curl -fsSL https://podnest.dev/install.sh \| sh` installs the preview |

It runs on a real ARM64 server with three apps, now as 0.1.5-preview.2, with real domains and Let's Encrypt
certificates, directly and behind Cloudflare. A push to a real GitHub repository was live
there 8 seconds later. **Everything else that talks to an outside service is experimental:** it was
tested against stand-ins, not with real accounts.

## In review

All branches start with `claude/project-thread-`; the table gives the end. "In batch" means that an
Integrator has already joined it and is testing it.

| Batch branch | Holds | State |
|---|---|---|
| `batch/work-16` (PR 308, "batch 14") | 268, 281, 293, 298, 299, 300, 303, 315, 316 (its first part), 320, 321, 322 | Full check runs at 6ba62617, the two earlier faults were in tests. One sample build with Nixpacks failed on it. **Next to land**, `main` is kept free for it |
| Screens batch 38, on `h5gm4o` | 317 (texts), 319, 324, 325, 330, choosing the server of something new, all tabs for one-click services | Its browser tests passed. Lands right after batch 14 |
| `batch/work-18` (PR 329, "batch 15") | 306, 307, 317, 319, 325 and the newest commits of 268, 293, 300, 315, on top of batch 14 | Full check runs at 73ab455d |

| PR | Branch | What | Review | Next |
|---|---|---|---|---|
| 268 | `6k3md5` | Ports, config files, server folders and Docker options for apps | Cleared | In batch 14 and 15 |
| 281 | `mgfeyu` | A preview for every branch | Cleared | In batch 14 |
| 293 | `odgj49` | Deploys that undo themselves, and an alert when one fails | Cleared | In batch 14 and 15 |
| 295 | `vrlxez` | Several copies of an app on the same server | Two things must change first | Do not merge yet |
| 298 | `rmoudh` | Notice when GitHub ends a build without a word | Cleared | In batch 14 |
| 299 | `klut1f` | Work on a copy of a database | Cleared | In batch 14 |
| 300 | `5gd05n` | Docker Swarm, switched off | Cleared to land switched off | In batch 14 and 15 |
| 303 | `rpdila` | Nixpacks, Heroku and Paketo tried on ARM | - | In batch 14 |
| 306 | `n1d0w2` | A Git connection says if it works and when its host last sent something | Not seen | In batch 15 |
| 307 | `alhsu6` | The firewall lets in the servers of the same Swarm, clear reasons when it can't work | Cleared | In batch 15 |
| 315 | `sd55fm` | Pages for ports, config files, folders and options | Screens | In batch 14 and 15 |
| 316 | `mk0nz2` | Now also: files from the browser, `[skip ci]`, a message when a deploy worked | Fixes are asked for | Only its first part is in batch 14 |
| 317 | `jnp2t6` | Private base images for Compose projects that build from a Dockerfile | Cleared | In batch 15 |
| 319 | `i8u4zs` | Backups say when they were restored, right steps for a lost server | Screens | In both later batches |
| 320 | `4v122v` | Private images in one-click services | Cleared | In batch 14 |
| 321 | `isg62a` | DNS records for people's domains, if a person chooses it | Cleared | In batch 14 |
| 322 | `z39max` | A server terminal that cannot open says why | Cleared | In batch 14 |
| 324 | `gcy1es` | The page for 321, and all tabs for one-click services | Screens | In screens batch 38 |
| 325 | `dhz3hp` | Move a service to another server from its settings | Screens | In screens batch 38 |
| 327 | `tvffq7` | The release check notices a busy port 443 at once | - | Core, right after batch 14 |
| 328 | `cjsa4q` | Connect a database to an app in one step (database step 0008) | Three fixes were asked for | Core, when cleared |
| 330 | `v7jybj` | Sign-in in the middle on a phone | Screens | In screens batch 38 |
| 332 | `2ihsew` | Podnest's own domains on a page in Settings | The root part needs one fix, the rest is not reviewed | When cleared. The second preview is out, so it may land |
| 333 | `16sz8b` | Apps without a web page, and private apps | Not reviewed yet, it touches Docker | Its full test run is going |

**Pushed, without a pull request:** `otjes7` leads a path of a site to another place, `bm92wu` loads a
database file and downloads a backup, `0ragop` holds the docs page for choosing the server.

## What is left

**Built, not on GitHub yet.** The private pack has the code and its state.

| What | Waits for |
|---|---|
| Masked copy of the database for previews (cleared), then a comment with the preview's address (cleared) | 281 and 299 |
| A separate build server (cleared) | 303, its branch is still in use. Then `make check` and a pull request |
| Logs of databases | Its tests and a review |
| Address, commit and branch as env vars, fields for the build and install command, single-page apps | 298. Two more build settings are being added |
| Backups: a restore ends when nothing moves, the right data for a lost server, a test of a new place | 299 and a review |
| "Forgot password" and changing one's own name and email | Fixes from its review |
| Usage graphs for every service | 325, and the end of its tests |
| Check and copies of Podnest's own SQLite database (reviewed) | Core lands it. It conflicted with `main` in `start.rs` |

**Being built:**

- A star domain such as `*.shop.com` for one app.
- A database's own settings (done), then the update to a newer main version with a way back.
- Backups of a database inside a Compose project.
- A deploy without the build cache, and stopping at a chosen stage of a Dockerfile.

These close the gaps found by comparing Podnest with Dokploy, Coolify, Vercel and Render. The owner wants
nothing left out. The private pack has the table of all 28 and who builds each. Left for v1: a single
command in a fresh copy of an app, private Git submodules, a limit for disk space. The large ones (build
server, Compose databases, database versions, star domains) also go to v1 if they are not proven by the
evening of 3 January.

**Also to do:**

- Swarm stays switched off until it was tried on real servers. That needs three rented servers for a day,
  and the owner's yes.
- Templates: all 948 have a result. 782 work, 78 do not, and 88 were not tested, mostly because they want
  control over the server. Only those that work are listed.
- Trials with real accounts of outside services. Only GitHub, Let's Encrypt and Cloudflare in
  front of a site were tried.

## Known gaps

- One app on several servers, moves with data and backups of volumes were tried only in tests, not on real
  servers. An app is offline while its volumes are copied.
- Graphics cards were never tried with a real card.
- Not tried on a real server: a restart, a tunnel, a certificate over DNS, a second server.
  Ubuntu 22.04, 24.04 and Debian 12 passed as played servers in containers.
- Five tests in `server_safety.rs` need Debian's package server, which many cloud machines block. The
  Dragonfly, libSQL and Railpack tests are ignored by default. Run all of them before the beta.
- Visitors over IPv6 are refused by an app with IP rules.
- Changing a site can still lose a rare request on a busy server.
- Builds on GitHub's machines never ran in a whole real deploy: the test account has no free minutes left
  until January. Try again from 1 January.
- GitHub's full run takes about 24 minutes. The label `full check` on a pull
  request runs it there. Read each failure, it can be real.
- The newest public preview is **0.1.5-preview.2**, made from 23e403bc on 31 December for Intel and ARM.
  It takes about 138 MB after some use on Intel. The downloads of the command line have the same number.
  The next one needs a new version number first.
- The owner said yes to previews until the beta. The beta release itself needs its own yes.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. Land batch 14 (PR 308) when its full check is green, then screens batch 38, then batch 15 (PR 329) and
   327.
2. Open the pull requests that waited for batch 14: see the table above. Each needs its review.
3. Land 295, 316, 328, 332 and 333 when their reviews are cleared.
4. Raise the version, measure the memory, publish the third preview, and update the test server to it.
5. Finish the tests on real domains: the wildcard waits for a token from the owner, the tunnel comes after
   it. Try the build on GitHub's machines again from 1 January.
6. Keep the docs and `site/src/data/features.json` in step with what lands.
7. After the feature stop: run every ignored test, the 15 checks under "Done means" in the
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
