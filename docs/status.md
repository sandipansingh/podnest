# Status: where the work stands

Last refreshed: **1 January 2027, 02:40 IST (31 December, 21:10 UTC)**, at `main` e7d26580.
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
| Deploys | From a public or private Git repository, a ready image or a local folder (`podnest up`). A Dockerfile pasted into the dashboard. Railpack, a Dockerfile, Nixpacks, Heroku's or Paketo's buildpacks, on the server, on another server that only builds, or on GitHub's machines, with own commands, output folder and a build without the cache, private images from a registry, also as the base of a Dockerfile, files dropped in the browser, a command before going live, settings in `podnest.toml`, file patches, rollback, also together with the database (SQLite too), deploys that undo themselves when errors rise (off by default), an alert when one fails, repair after a restart (16 cases tested), a list of what is saved but not live, and a timeline of the app. Every version has its own address, and old ones sleep until somebody visits |
| Git | Deploys on a push from 7 Git hosts, on a new tag or only for chosen folders, not for a commit that says `[skip ci]`, with the result shown at the Git host, and if a person wants it only after the tests at GitHub passed. Private submodules that a person names (not in Compose projects). Connecting GitHub in a few clicks, previews of pull requests and of every branch, with a copy of the database in which personal data is hidden, and with a comment on the pull request, a check if a connection works, deploy hooks |
| Domains | Own domains with proof of ownership and DNS checks, HTTPS, own certificates, one certificate for all addresses below the apps domain, a star such as `*.shop.com` for one app, compressed pages, Cloudflare Tunnel, DNS records made by Podnest if a person chooses it, leading a path to another place, password, IP rules, headers, maintenance and error pages, login gate |
| Data | PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse, libSQL and SQLite, with tunnels to them. Encrypted backups and restores of databases and volumes, also into another service or a copy to work on, to a folder, S3, SFTP or WebDAV, checked by restoring them. Also one database inside a Compose project while it runs. Loading a dump from another server and downloading a backup. A database connects to an app in one step. Podnest also backs itself up, and one command brings a lost server back |
| Apps | Public, private to the environment, or without any address (workers, bots). Volumes, ports, config files, server folders and a safe list of Docker options, stop, start and restart, usage graphs for up to 30 days, several copies on one server, live logs of databases, the disk space of an app with a message or a stop, a look at files and a terminal in the container, graphics cards, sandboxes for code nobody checked (off by default) |
| Compose | Docker Compose projects from Git or pasted in, with pages, private images (also as the base of a Dockerfile), scheduled jobs, and updates without a stop for pages that keep no data. Export of a project to plain Compose files |
| One-click | 782 templates that passed a start test. Install and update, which goes back by itself if it fails, with new passwords for every install, private images, and the same tabs as apps |
| Projects | Environments, shared variables, tags, copying (also Compose projects), moving between environments, a map, export to a file and import of it, import from Dokploy and Coolify with their Compose projects and empty volumes |
| Servers | Several servers over SSH, one app on several of them, moving services with their data, choosing the server of something new, CrowdSec, scheduled commands on a server, renting one at a cloud, monitoring, alerts (also to Slack, Discord and Telegram, for the whole team or only some apps), public status pages, usage, a firewall for apps and builds on every server, firewall, SSH and update settings for every server, also Podnest's own, scans of images for known holes, GitHub Actions jobs on own servers, a terminal on a server itself (off by default) |
| People | Passwords, passkeys, two-factor codes, sign-in with Google, GitHub and others, OIDC, SAML, SCIM, teams, own roles, limits, API keys, invites, changing one's own name and email, "Forgot password" by email (off until an Owner chooses the email connection) |
| Control | Audit log, undo, a bin that empties itself after 7 days, plans that a person approves, MCP server for AI apps, an AI assistant with your own key or a saved connection |
| Connections | Git, DNS, clouds, log targets, image registries, AI providers, secrets from outside stores, which env vars of apps and Compose projects can point to |
| Tools | CLI (`up`, `dev`, `doctor`, `mcp`) with ready downloads for macOS, Linux and Windows, TypeScript SDK, Terraform, OpenTofu and Pulumi |
| Running it | Installer with one line and no questions, changing Podnest's own addresses later, also in the dashboard, updates that go back by themselves, release image, moving from SQLite to PostgreSQL, scheduled jobs in apps, log targets, request logs and visitor counts, safe behaviour on a full disk |
| Look | The approved look on all pages, and a sign-in page of our own |
| Website | [podnest.dev](https://podnest.dev) is live in its own layout, with docs. Every merge that changes `site/` goes live by itself. The line `curl -fsSL https://podnest.dev/install.sh \| sh` installs the preview |

It runs on a real ARM64 server with three apps, now as 0.1.5-preview.3, with real domains and Let's
Encrypt certificates, directly, behind Cloudflare and through a Cloudflare Tunnel, and with one
certificate for all apps from Cloudflare DNS. A push to a real GitHub repository was live there 8 seconds
later. **Everything else that talks to an outside service is experimental:** it was tested against
stand-ins, not with real accounts.

## In review

All branches start with `claude/project-thread-`; the table gives the end. "In batch" means that an
Integrator has already joined it and is testing it.

| Batch branch | Holds | State |
|---|---|---|
| `batch/work-29` ("engine batch 26", PR 404) | 363 and 377 (fixes), 374, 382, 396, 407, version 0.1.5-preview.4 | Reviewed. Full check runs at fe017978 until about 03:05 IST. One old test there still expects the earlier way of waking an app, and its correction is being tested. **Lands next.** The fourth preview is made from it, and nothing else lands before |
| `batch/core-47` | 376, 385, 399 | Pushed at 6f74efd4. One test failed on GitHub, about measuring a second server. The Core Integrator looks for the cause |
| `batch/core-48`, on top of 47 | 403, 414 | Pushed at 51d6f3a9. Build and lint pass, the full check runs |
| Engine batch 27, not pushed yet | 373, 383, 393, 405, 406, the last commits of 363 and 377 | Joined, checks run |

| PR | Branch | What | Review | Next |
|---|---|---|---|---|
| 363 | `cbkovo` | Disk space of an app: small fixes, the rest is in `main` | Cleared at b8e0a413 | Batch 26, its last commit in engine batch 27 |
| 373 | `ktpk0r` | Newer versions of images: tell the team, or update by itself | Cleared at 892312e1 | Engine batch 27, after 376, with the patches from the private pack |
| 374 | `35j3a3` | Run one command in a fresh copy of an app (database step 0010) | Cleared | Batch 26 |
| 376 | `kz8gx2` | A team saves its own one-click templates | Cleared at 22ec1761 | Core batch 47 |
| 377 | `mgfeyu` | Two small additions to the previews. The comment is in `main` | Cleared at bac6fc19, three lines later not read | Batch 26, its last commit in engine batch 27 |
| 382 | `y6rz1p` | Apps sleep while nobody visits, and the next visitor wakes them | Cleared at 74005c20 | Batch 26. The branch has newer commits: compare |
| 383 | `vrlxez` | More copies of an app while it is busy | No review recorded | Review, then engine batch 27 |
| 385 | `bv9iqj` | Keep and search older logs | Cleared at 9d0ffb92, full check green at b6bdeecf | Core batch 47 |
| 393 | `hkar91` | Restart an app that runs but no longer answers | Cleared at 27714329 | Engine batch 27 |
| 396 | `vom8lh` | Tell teams about new security holes in running apps | Cleared at 160cf594 | Batch 26 |
| 397 | `6k3md5` | A database's own settings, and its update to a newer version | Cleared at 90b31c99 | A batch after 26, together with 415. Keep the new kinds of jobs of 382 and 397 |
| 399 | `i8u4zs` | A team can require two-factor codes of everyone | Cleared at 49539811 | Core batch 47 |
| 403 | `jqxo4y` | Block bots by name and path | Cleared at 28a50246, later joined with `main` | Core batch 48 |
| 405 | `bm92wu` | Loading a database file ends when nothing moves | No review recorded | Engine batch 27 |
| 406 | `otjes7` | "Ready" means reachable, and a clearer tunnel setup | Full check green at fe4cd4d7. A last yes is still open | Engine batch 27, after the preview |
| 407 | `tvffq7` | `web` and `engine` give free memory back, about 25 MB less | No review recorded | Batch 26 |
| 408 | `fu5h1g` | Backups to Azure Blob Storage and Google Drive, experimental | One fix was asked for | Push the fix, then a core batch with the patches from the private pack |
| 412 | `vknv1w` | Move a project to another team | Cleared at 66e9c892 | A batch. Joined with 385, a move must also clear the older logs |
| 413 | `uie0sz` | Quiet times without deploys, and one planned deploy per app | One small fix with a test, then it is cleared | Fix, then a batch |
| 414 | `hf2x8x` | A Dockerfile, its stage and the number of copies in the imports | Cleared at 6e50ec54 | Core batch 48 |
| 415 | `klut1f` | A restore puts the old data back also after a database gave up on a lock | Cleared at e8628abe | Before or with 397 |

## What is left

**Built, not on GitHub yet.** The private pack has the code and its state.

| What | Waits for |
|---|---|
| Previews for Compose projects | Its fix is made. A pull request after 377 is in `main`, where the reviewer reads the fix |
| Choosing the copy on the Logs page | 385 and 383 |
| Leaving one-off commands out of the check for security holes | 374 and 396 |
| A limit for locked tables also for databases inside Compose projects | 415 |
| Check and copies of Podnest's own SQLite database (reviewed) | Core lands it. It conflicted with `main` in `start.rs` |

On 31 December at 22:45 IST the owner opened the scope for a list of new features that people ask other
platforms for, and approved all of it. The list and its order are in the private pack. Ideas marked "after
the beta" start after 4 January. All others, and all gaps against Dokploy, Coolify, Vercel and Render, are
built, and in `main` or on their way there. What is not proven by the evening of 3 January is switched off
and listed as planned.

**Also to do:**

- Docker Swarm is in `main`, switched off. The owner paused it on 31 December: it is planned for v1. Do not
  switch it on, and do not ask for servers.
- Templates: all 948 have a result. 782 work, 78 do not, and 88 were not tested, mostly because they want
  control over the server. Only those that work are listed.
- Trials with real accounts of outside services. Only GitHub, Let's Encrypt and Cloudflare
  (in front of a site, DNS, a tunnel) were tried. Waiting for GitHub's tests, the comment on a pull request
  and private submodules were not. The owner wants no test with a real GitLab account for now.

## Known gaps

- One app on several servers, moves with data and backups of volumes were tried only in tests, not on real
  servers. An app is offline while its volumes are copied.
- Graphics cards were never tried with a real card.
- Not tried on a real server: a restart, a second server, a separate build server.
  Ubuntu 22.04, 24.04 and Debian 12 passed as played servers in containers.
- Five tests in `server_safety.rs` need Debian's package server, which many cloud machines block. The
  Dragonfly, libSQL and Railpack tests are ignored by default. Run all of them before the beta.
- Visitors over IPv6 are refused by an app with IP rules.
- Changing a site can still lose a rare request on a busy server.
- Builds on GitHub's machines never ran in a whole real deploy: the test account has no free minutes left
  until January. Try again from 1 January.
- GitHub's full run takes about 24 minutes. The label `full check` on a pull
  request runs it there. Read each failure, it can be real.
- The newest public preview is **0.1.5-preview.3**, made from 2e718dbb on 31 December for Intel and ARM.
  It takes about 140 MB after some use on Intel, the limit is 150 MiB. Nothing that landed since engine
  batch 16 is in it. `main` at 1d7b5be2 took 145 MB, and 407 brings that to about 120.
- Now and then a few engine tests hang on GitHub's machines. The Engine Integrator looks for the cause.
- The owner said yes to previews until the beta. The beta release itself needs its own yes.
- "Forgot password" was not tried with a real mail provider, and Podnest's own domains in the dashboard
  not with Let's Encrypt.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. Land engine batch 26 (PR 404) when only the one old test is left and its correction passes. Until then
   nothing else in Rust or the dashboard goes into `main`.
2. From that commit publish the fourth preview, measure its memory, and update the test server to it.
3. Land core batch 47, core batch 48 and engine batch 27, one after the other.
4. Then 397 with 415, 412, 413 and 408, and open the pull request for previews of Compose projects.
5. Try with real accounts what waits for the preview: GitHub's tests before a deploy, and the comment on a
   pull request. Both need two more rights for Podnest's app at GitHub, which only the owner can give. Try
   the build on GitHub's machines again on 1 January.
6. Keep the docs, the README and `site/src/data/features.json` in step with what lands.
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
