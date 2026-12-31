# Status: where the work stands

Last refreshed: **31 December 2026, 22:09 IST (16:39 UTC)**, at `main` 7e38f233.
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
| Deploys | From a public or private Git repository, a ready image or a local folder (`podnest up`). Railpack, a Dockerfile, Nixpacks, Heroku's or Paketo's buildpacks, on the server or on GitHub's machines, private images from a registry, also as the base of a Dockerfile, a command before going live, settings in `podnest.toml`, file patches, rollback, also together with the database (SQLite too), deploys that undo themselves when errors rise (off by default), an alert when one fails, repair after a restart (16 cases tested). Every version has its own address, and old ones sleep until somebody visits |
| Git | Deploys on a push from 7 Git hosts, on a new tag or only for chosen folders, with the result shown at the Git host. Connecting GitHub in a few clicks, previews of pull requests and of every branch, a check if a connection works, deploy hooks |
| Domains | Own domains with proof of ownership and DNS checks, HTTPS, own certificates, one certificate for all addresses below the apps domain, Cloudflare Tunnel, DNS records made by Podnest if a person chooses it, password, IP rules, headers, maintenance and error pages, login gate |
| Data | PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse, libSQL and SQLite, with tunnels to them. Encrypted backups and restores of databases and volumes, also into another service or a copy to work on, to a folder, S3, SFTP or WebDAV, checked by restoring them. Podnest also backs itself up, and one command brings a lost server back |
| Apps | Volumes, ports, config files, server folders and a safe list of Docker options, stop, start and restart, one command in a fresh copy of an app (such as a migration), usage graphs for up to 30 days, a look at files and a terminal in the container, graphics cards, sandboxes for code nobody checked (off by default) |
| Compose | Docker Compose projects from Git or pasted in, with pages, private images (also as the base of a Dockerfile), scheduled jobs, and updates without a stop for pages that keep no data. Export of a project to plain Compose files |
| One-click | 782 templates that passed a start test. Install and update, which goes back by itself if it fails, with new passwords for every install, private images, and the same tabs as apps |
| Projects | Environments, shared variables, tags, copying (also Compose projects), moving between environments, a map, export to a file and import of it, import from Dokploy and Coolify with their Compose projects and empty volumes |
| Servers | Several servers over SSH, one app on several of them, moving services with their data, choosing the server of something new, CrowdSec, scheduled commands on a server, renting one at a cloud, monitoring, alerts (also to Slack, Discord and Telegram), usage, a firewall for apps and builds on every server, firewall, SSH and update settings for every server, also Podnest's own, scans of images for known holes, GitHub Actions jobs on own servers, a terminal on a server itself (off by default) |
| People | Passwords, passkeys, two-factor codes, sign-in with Google, GitHub and others, OIDC, SAML, SCIM, teams, own roles, limits, API keys, invites, changing one's own name and email, "Forgot password" by email (off until an Owner chooses the email connection) |
| Control | Audit log, undo, a bin that empties itself after 7 days, plans that a person approves, MCP server for AI apps, an AI assistant with your own key or a saved connection |
| Connections | Git, DNS, clouds, log targets, image registries, AI providers, secrets from outside stores, which env vars of apps and Compose projects can point to |
| Tools | CLI (`up`, `dev`, `doctor`, `mcp`) with ready downloads for macOS, Linux and Windows, TypeScript SDK, Terraform, OpenTofu and Pulumi |
| Running it | Installer with one line and no questions, changing Podnest's own addresses later, also in the dashboard, updates that go back by themselves, release image, moving from SQLite to PostgreSQL, scheduled jobs in apps, log targets, request logs and visitor counts, safe behaviour on a full disk |
| Look | The approved look on all pages, and a sign-in page of our own |
| Website | [podnest.dev](https://podnest.dev) is live in its own layout, with docs. Every merge that changes `site/` goes live by itself. The line `curl -fsSL https://podnest.dev/install.sh \| sh` installs the preview |

It runs on a real ARM64 server with three apps, now as 0.1.5-preview.2, with real domains and Let's Encrypt
certificates, directly, behind Cloudflare and over Cloudflare DNS. A push to a real GitHub repository was live
there 8 seconds later. **Everything else that talks to an outside service is experimental:** it was
tested against stand-ins, not with real accounts.

## In review

All branches start with `claude/project-thread-`; the table gives the end. "In batch" means that an
Integrator has already joined it and is testing it.

| Batch branch | Holds | State |
|---|---|---|
| `batch/work-20` (PR 350, "batch 17") | 295, 316, 339, 343, 348, 349 | Full check runs at 06bba6bb. **Next to land** |
| `batch/core-39` | Batch 17 joined with Core batch 38, which is in `main` | Full check runs at 80ce786f. If both are green, batch 17 can join `main` and land without another run |
| `batch/work-21` (PR 353, "batch 18") | 335 and the last commit of 332, on top of batch 17 | Full check runs at f347a92c |

| PR | Branch | What | Review | Next |
|---|---|---|---|---|
| 295 | `vrlxez` | Several copies of an app on the same server | Cleared | In batch 17 |
| 316 | `mk0nz2` | Files from the browser, `[skip ci]`, a message when a deploy worked | Cleared | In batch 17 |
| 328 | `cjsa4q` | Connect a database to an app in one step (database step 0008) | Cleared at 1eb1a4bd | After batch 17: it must be joined with 343 |
| 332 | `2ihsew` | One more commit for Podnest's own domains, about ending sessions. The rest is in `main` | The rest was cleared | In batch 18 |
| 333 | `16sz8b` | Apps without a web page, and private apps | Cleared, but it needs one warning about server ports after joining `main` | The end of its full test run |
| 335 | `bm92wu` | Load a database from a file, download a backup | Changes were asked for. A newer commit is pushed, its second look is not done | In batch 18. The second look comes before the merge |
| 339 | `5gd05n` | The firewall follows a Docker Swarm. Swarm stays switched off | Cleared | In batch 17 |
| 343 | `mgfeyu` | A preview can have a copy of the database with personal data hidden | Cleared | In batch 17 |
| 344 | `rpdila` | A separate build server. Draft | Cleared at 7b2f4119, `main` was joined later | `make check` runs |
| 345 | `klut1f` | Stuck restores end, a lost server gets the right data, a backup place can be tried | Changes were asked for. A newer commit is pushed, its second look is not done | When cleared. Before 347 |
| 346 | `rmoudh` | Address, commit and branch as env vars, build fields, single-page apps, no cache, a stage of a Dockerfile. Draft | Not reviewed | `make check` runs, then a review |
| 347 | `jnp2t6` | Back up a database inside a Compose project while it runs. Draft | Five fixes were asked for | After 345. It and 335 must know each other |
| 348 | `z39max` | Live logs of databases | Cleared | In batch 17 |
| 349 | `otjes7` | Lead a path of a site to another place | Cleared | In batch 17 |
| 354 | `dhz3hp` | A connection's form never opens again with old values | Screens | Open |

## What is left

**Built, not on GitHub yet.** The private pack has the code and its state.

| What | Waits for |
|---|---|
| A comment on the pull request with the preview's address (cleared) | 343 |
| A star domain such as `*.shop.com` for one app | 349, and its full test run (cleared) |
| A database's own settings, with its page | A pull request, 268 is in `main` |
| A button that tries a backup place | 345 |
| Smaller limits on what another server may answer (cleared) | Its tests with real Docker |
| Check and copies of Podnest's own SQLite database (reviewed) | Core lands it. It conflicted with `main` in `start.rs` |

**Being built:** the update of a database to a newer main version, with a way back, and private Git
submodules for apps (built, not reviewed).

These close the gaps found by comparing Podnest with Dokploy, Coolify, Vercel and Render. The owner wants
nothing left out. The private pack has the table of all 28 and who builds each. Left for v1: a single
command in a fresh copy of an app, a limit for disk space. The large ones (build server, Compose databases,
database versions, star domains) also go to v1 if they are not proven by the evening of 3 January.

**Also to do:**

- Swarm stays switched off until it was tried on real servers. That needs three rented servers for a day,
  and the owner's yes. If that test can't start by about noon on 2 January, Swarm goes into v1.
- Templates: all 948 have a result. 782 work, 78 do not, and 88 were not tested, mostly because they want
  control over the server. Only those that work are listed.
- Trials with real accounts of outside services. Only GitHub, Let's Encrypt, Cloudflare
  in front of a site, Cloudflare DNS for one certificate for all apps and the Cloudflare Tunnel were tried.

## Known gaps

- One app on several servers, moves with data and backups of volumes were tried only in tests, not on real
  servers. An app is offline while its volumes are copied.
- Graphics cards were never tried with a real card.
- Not tried on a real server: a restart, a tunnel without a public address, the renewal of a certificate over DNS,
  DNS records made by Podnest, a second server.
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
  It takes about 138 MB after some use on Intel. **0.1.5-preview.3** is being built from
  2e718dbb and publishes itself only if all its tests pass. Its Git tag and downloads of the command line
  are out already, from af3d2c82, a little newer.
- The owner said yes to previews until the beta. The beta release itself needs its own yes.
- "Forgot password" was not tried with a real mail provider, and Podnest's own domains in the dashboard
  not with Let's Encrypt.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. See if 0.1.5-preview.3 is published. Then install it with the line on fresh servers, and update the test
   server to it.
2. Land batch 17 (PR 350) when its full check and the one of `batch/core-39` are green, then batch 18
   (PR 353).
3. Land 328 joined with 343, then 333, 344, 345 and 346 when they are cleared and their tests are over.
   347 follows 345.
4. Open the pull requests that wait: see the table above. Each needs its review.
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
