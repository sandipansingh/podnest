# Status: where the work stands

Last refreshed: **31 December 2026, 23:44 IST (18:14 UTC)**, at `main` 57343b23.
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
| Deploys | From a public or private Git repository, a ready image or a local folder (`podnest up`). Railpack, a Dockerfile, Nixpacks, Heroku's or Paketo's buildpacks, on the server or on GitHub's machines, private images from a registry, also as the base of a Dockerfile, files dropped in the browser, a command before going live, settings in `podnest.toml`, file patches, rollback, also together with the database (SQLite too), deploys that undo themselves when errors rise (off by default), an alert when one fails, repair after a restart (16 cases tested). Every version has its own address, and old ones sleep until somebody visits |
| Git | Deploys on a push from 7 Git hosts, on a new tag or only for chosen folders, not for a commit that says `[skip ci]`, with the result shown at the Git host. Connecting GitHub in a few clicks, previews of pull requests and of every branch, with a copy of the database in which personal data is hidden, a check if a connection works, deploy hooks |
| Domains | Own domains with proof of ownership and DNS checks, HTTPS, own certificates, one certificate for all addresses below the apps domain, Cloudflare Tunnel, DNS records made by Podnest if a person chooses it, leading a path to another place, password, IP rules, headers, maintenance and error pages, login gate |
| Data | PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse, libSQL and SQLite, with tunnels to them. Encrypted backups and restores of databases and volumes, also into another service or a copy to work on, to a folder, S3, SFTP or WebDAV, checked by restoring them. Loading a dump from another server and downloading a backup. A database connects to an app in one step. Podnest also backs itself up, and one command brings a lost server back |
| Apps | Volumes, ports, config files, server folders and a safe list of Docker options, stop, start and restart, usage graphs for up to 30 days, several copies on one server, live logs of databases, a look at files and a terminal in the container, graphics cards, sandboxes for code nobody checked (off by default) |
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

It runs on a real ARM64 server with three apps, now as 0.1.5-preview.3, with real domains and Let's Encrypt
certificates, directly and behind Cloudflare. A push to a real GitHub repository was live
there 8 seconds later. **Everything else that talks to an outside service is experimental:** it was
tested against stand-ins, not with real accounts.

## In review

All branches start with `claude/project-thread-`; the table gives the end. "In batch" means that an
Integrator has already joined it and is testing it.

| Batch branch | Holds | State |
|---|---|---|
| `batch/core-43` | 364, 368, 369 | Full check runs at 308a477a |
| `batch/work-24` (PR 375, "batch 21") | 333, 367, limits on short outputs from other servers | Full check runs at 80e9c41b |

| PR | Branch | What | Review | Next |
|---|---|---|---|---|
| 333 | `16sz8b` | Apps without a web page, and private apps | Cleared at 7de0bfc5, `main` was joined later | In batch 21 |
| 344 | `rpdila` | A separate build server | Cleared at 7b2f4119, `main` was joined later | Ready for an engine batch, which must run the slow engine tests |
| 346 | `rmoudh` | Address, commit and branch as env vars, build fields, single-page apps, no cache, a stage of a Dockerfile | No review is recorded on GitHub yet | 372 and the private submodules are built on it, so it goes first |
| 347 | `jnp2t6` | Back up a database inside a Compose project while it runs. Draft | Cleared at 39be593e and 825a2ada | An engine batch. 335 is in `main`, and must refuse such a backup |
| 363 | `cbkovo` | Disk space of an app: show it, tell the team, stop the app if a person chose that | Cleared at d5013b95 | An engine batch |
| 364 | `jqxo4y` | Compressed pages | Cleared | In core batch 43 |
| 365 | `n1d0w2` | Deploy a push only after its tests passed | Three fixes were asked for | Fix, second look, a try with a real repository |
| 366 | `yisx1m` | A public status page | Cleared at 96ba983d | Core batch 44 |
| 367 | `otjes7` | A star domain such as `*.shop.com` for one app | Cleared | In batch 21 |
| 368 | `xjt35u` | Show what is saved but not live yet | Cleared | In core batch 43 |
| 369 | `5orf7d` | Alerts for only some apps or projects | Cleared | In core batch 43 |
| 370 | `bm92wu` | A team can have three unread database files | Not reviewed | Core batch 44 |
| 371 | `uie0sz` | What happened to an app, on one line of time | Cleared | Its full test run |
| 372 | `hf2x8x` | Apps from a pasted Dockerfile | Cleared at d79d8def | After 346. Whichever of 368 and 372 lands second hides the setting `dockerfile` in the list of waiting changes |
| 373 | `ktpk0r` | Newer versions of images: tell the team, or update by itself | Two fixes were asked for | Fix, second look |
| 374 | `35j3a3` | Run one command in a fresh copy of an app (database step 0010) | Three fixes were asked for | Fix, second look |
| 376 | `kz8gx2` | A team saves its own one-click templates | Three fixes were asked for | Fix, second look. It and 373 must know each other |
| 377 | `mgfeyu` | A comment with the address of the preview, and the pull request's number as an env var | The comment was cleared | A look at the number |

**Pushed, without a pull request:**

| Branch | What |
|---|---|
| `y6rz1p` | Apps sleep while nobody visits, and the next visitor wakes them |
| `vknv1w` | Move a project to another team |
| `7zv54i` | Private Git submodules, on top of 346 |
| `bv9iqj` | Keep and search older logs |
| `vrlxez` | More copies of an app while it is busy |
| `fu5h1g` | Backups to Azure Blob Storage and Google Drive |

## What is left

**Built, not on GitHub yet.** The private pack has the code and its state.

| What | Waits for |
|---|---|
| Deploy times: quiet times, and one planned deploy per app | 371 |
| A second try for backups | A safety review. 345 is in `main` |
| A database's own settings, with its page | A pull request |
| A button that tries a backup place | A pull request. 345 is in `main` |
| Check and copies of Podnest's own SQLite database (reviewed) | Core lands it. It conflicted with `main` in `start.rs` |

**Being built:** the update of a database to a newer main version, previews for Compose projects, blocking
bots, two-step sign-in for a whole team, warnings about security holes in apps, and repairing broken apps
by itself.

On 31 December at 22:45 IST the owner opened the scope for a list of new features that people ask other
platforms for, and approved all of it. The list and its order are in the private pack. Ideas marked "after
the beta" start after 4 January. The gaps against Dokploy, Coolify, Vercel and Render are built or in
review, up to the update of a database. What is not proven by the evening of 3 January is switched off and
listed as planned.

**Also to do:**

- Docker Swarm is in `main`, switched off. The owner paused it on 31 December: it is planned for v1. Do not
  switch it on, and do not ask for servers.
- Templates: all 948 have a result. 782 work, 78 do not, and 88 were not tested, mostly because they want
  control over the server. Only those that work are listed.
- Trials with real accounts of outside services. Only GitHub, Let's Encrypt and Cloudflare in
  front of a site were tried. The owner wants no test with a real GitLab account for now.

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
- The newest public preview is **0.1.5-preview.3**, made from 2e718dbb on 31 December for Intel and ARM.
  It takes about 140 MB after some use on Intel, the limit is 150 MiB. Its Git tag and the downloads of
  the command line come from af3d2c82, a little newer. What batches 16 to 20 brought is not in it.
- The owner said yes to previews until the beta. The beta release itself needs its own yes.
- "Forgot password" was not tried with a real mail provider, and Podnest's own domains in the dashboard
  not with Let's Encrypt.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. Land core batch 43 and engine batch 21 (PR 375) when their full checks are green, one after the other.
2. Then 346, 344, 347, 363 and core batch 44 (366, 370). After 346 come 372 and the private submodules.
3. Finish the reviews of 365, 373, 374, 376 and 377, and open the pull requests that are missing.
4. Raise the version, measure the memory, publish the fourth preview, and update the test server to it.
5. Finish the tests on real domains: the wildcard waits for a token from the owner, the tunnel comes after
   it. Try the build on GitHub's machines again from 1 January.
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
