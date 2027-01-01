# Status: where the work stands

Last refreshed: **1 January 2027, 04:59 IST (31 December, 23:29 UTC)**, at `main` 209dd51a.
It is refreshed every hour while work is running. If this copy is old, look for an open pull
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
| Deploys | From a public or private Git repository, a ready image or a local folder (`podnest up`). A Dockerfile pasted into the dashboard. Railpack, a Dockerfile, Nixpacks, Heroku's or Paketo's buildpacks, on the server, on another server that only builds, or on GitHub's machines, with own commands, output folder and a build without the cache, private images from a registry, also as the base of a Dockerfile, files dropped in the browser, a command before going live, settings in `podnest.toml`, file patches, rollback, also together with the database (SQLite too), deploys that undo themselves when errors rise (off by default), an alert when one fails, repair after a restart (16 cases tested), a list of what is saved but not live, a timeline of the app, quiet times without deploys, and one planned deploy. Every version has its own address, and old ones sleep until somebody visits |
| Git | Deploys on a push from 7 Git hosts, on a new tag or only for chosen folders, not for a commit that says `[skip ci]`, with the result shown at the Git host, and if a person wants it only after the tests at GitHub passed. Private submodules that a person names (not in Compose projects). Connecting GitHub in a few clicks, previews of pull requests and of every branch, with a copy of the database in which personal data is hidden, and with a comment on the pull request, a check if a connection works, deploy hooks |
| Domains | Own domains with proof of ownership and DNS checks, HTTPS, own certificates, one certificate for all addresses below the apps domain, a star such as `*.shop.com` for one app, compressed pages, blocking of bots, Cloudflare Tunnel, DNS records made by Podnest if a person chooses it, leading a path to another place, password, IP rules, headers, maintenance and error pages, login gate |
| Data | PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse, libSQL and SQLite, with tunnels to them. Encrypted backups and restores of databases and volumes, also into another service or a copy to work on, to a folder, S3, SFTP or WebDAV, checked by restoring them. A database's own settings, and its update to a newer version with a way back. Also one database inside a Compose project while it runs. Loading a dump from another server and downloading a backup. A database connects to an app in one step. Podnest also backs itself up, and one command brings a lost server back |
| Apps | Public, private to the environment, or without any address (workers, bots). Volumes, ports, config files, server folders and a safe list of Docker options, stop, start and restart, sleep while nobody visits (off by default), one command in a fresh copy of an app (such as a migration), usage graphs for up to 30 days, several copies on one server, more of them while it is busy, restart of an app that hangs, newer versions of its image (all three off by default), live logs of databases, older logs that stay searchable for up to 30 days (off by default), the disk space of an app with a message or a stop, a look at files and a terminal in the container, graphics cards, sandboxes for code nobody checked (off by default) |
| Compose | Docker Compose projects from Git or pasted in, with pages, private images (also as the base of a Dockerfile), scheduled jobs, and updates without a stop for pages that keep no data. Export of a project to plain Compose files |
| One-click | 782 templates that passed a start test, and a team's own ones. Install and update, which goes back by itself if it fails, with new passwords for every install, private images, and the same tabs as apps |
| Projects | Environments, shared variables, tags, copying (also Compose projects), moving between environments, a map, export to a file and import of it, import from Dokploy and Coolify with their Compose projects, Dockerfiles and empty volumes |
| Servers | Several servers over SSH, one app on several of them, moving services with their data, choosing the server of something new, CrowdSec, scheduled commands on a server, renting one at a cloud, monitoring, alerts (also to Slack, Discord and Telegram, for the whole team or only some apps), public status pages, a nightly look for known security holes in running apps (off by default), usage, a firewall for apps and builds on every server, firewall, SSH and update settings for every server, also Podnest's own, scans of images for known holes, GitHub Actions jobs on own servers, a terminal on a server itself (off by default) |
| People | Passwords, passkeys, two-factor codes (a team can require them), sign-in with Google, GitHub and others, OIDC, SAML, SCIM, teams, own roles, limits, API keys, invites, changing one's own name and email, "Forgot password" by email (off until an Owner chooses the email connection) |
| Control | Audit log, undo, a bin that empties itself after 7 days, plans that a person approves, MCP server for AI apps, an AI assistant with your own key or a saved connection |
| Connections | Git, DNS, clouds, log targets, image registries, AI providers, secrets from outside stores, which env vars of apps and Compose projects can point to |
| Tools | CLI (`up`, `dev`, `doctor`, `mcp`) with ready downloads for macOS, Linux and Windows, TypeScript SDK, Terraform, OpenTofu and Pulumi |
| Running it | Installer with one line and no questions, changing Podnest's own addresses later, also in the dashboard, updates that go back by themselves, release image, moving from SQLite to PostgreSQL, scheduled jobs in apps, log targets, request logs and visitor counts, safe behaviour on a full disk |
| Look | The approved look on all pages, and a sign-in page of our own |
| Website | [podnest.dev](https://podnest.dev) is live in its own layout, with docs. Every merge that changes `site/` goes live by itself. The line `curl -fsSL https://podnest.dev/install.sh \| sh` installs the preview |

It runs on a real ARM64 server with three apps, now as 0.1.5-preview.4, with real domains and Let's
Encrypt certificates, directly, behind Cloudflare and through a Cloudflare Tunnel, and with one
certificate for all apps from Cloudflare DNS. A push to a real GitHub repository was live there 8 seconds
later. **Everything else that talks to an outside service is experimental:** it was tested against
stand-ins, not with real accounts.

## In review

All branches start with `claude/project-thread-`; the table gives the end. "In batch" means that an
Integrator has already joined it and is testing it.

| Batch branch | Holds | State |
|---|---|---|
| `batch/core-49` | 412, a check and copies of Podnest's own SQLite database, limits on what is read from outside services | Pushed at fcd23393, the full check runs. **Lands next**, planned for 05:30 IST |
| 445, engine batch 30 (`batch/work-35`) | 423, 426, 429, 431, 432, 435, 437, 442, the last test of 413, version 0.1.5-preview.5 | Pushed at f46bbf49, the full check runs. Planned for 05:40 IST |

**The fifth preview is made when both are in `main`.** What is cleared later waits until after that cut.

| PR | Branch | What | Review | Next |
|---|---|---|---|---|
| 408 | `fu5h1g` | Backups to Azure Blob Storage and Google Drive, experimental | Cleared at c1361b92 | With or after core batch 49, when its full check passes |
| 412 | `vknv1w` | Move a project to another team | Cleared at c37e9390 | Core batch 49. A small follow-up for quiet times and notes comes later |
| 423 | `s18m3q` | A message when a scheduled job fails | Cleared | Engine batch 30 |
| 424 | `ef2tco` | A note and an own icon on an app | Cleared at 257a057e, has newer commits | A batch |
| 426 | `bc1nfh` | Podnest's web server starts again by itself, and somebody is told | Cleared at 3ae9a9c3 | Engine batch 30 |
| 429 | `rk5gve` | A port that is open only on the server itself | Cleared at 684759ea, has a newer commit | Engine batch 30 |
| 431 | `tvffq7` | `podnest-admin` stops and starts all sites on purpose | In the batch | Engine batch 30 |
| 432 | `gobg7t` | The deploy log names files that are only in Git LFS | In the batch | Engine batch 30 |
| 435 | `mgfeyu` | Previews for Compose projects, and previews of closed pull requests always go away | Cleared at b2bb8c72 | Engine batch 30 |
| 437 | `adrvil` | The terminal of an app stays for 2 minutes without its page | Cleared at 256ccf73 | Engine batch 30 |
| 439 | `t8pdaq` | Clear reasons for missing Compose files and download limits, free addresses stay out of search engines | No review recorded | Review, then a batch |
| 440 | `yisx1m` | The status page says that an app is stopped, and one app without checks hides nothing | Cleared at 2b01d314 | A batch |
| 441 | `0ragop` | Docs for connecting a database | Only `site/` | Screens Integrator |
| 442 | `vom8lh` | The check for security holes works on servers with a slow disk | Cleared at 8750a8c4 | Engine batch 30 |
| 443 | `u5u2d0` | A message before memory or processor time runs out | No review recorded | Review, then a batch |
| 444 | `n7go0w` | The disks stay free by themselves, and a choice how many versions stay | Three small fixes were asked for at bb918143 | Fix, a last look, then a batch |

## What is left

**Built, not on GitHub yet.** The private pack has the code and its state.

| What | Waits for |
|---|---|
| Downloading files from Git LFS | Cleared. Its pull request comes when 432 is in `main` |
| Backups: no empty folder after the last one is deleted | A pull request |
| Two small follow-ups, for previews and for the check for security holes | 435 and 442 |

On 31 December at 22:45 IST the owner opened the scope for a list of new features that people ask other
platforms for, and approved all of it. The list and its order are in the private pack. Ideas marked "after
the beta" start after 4 January. All others, and all gaps against Dokploy, Coolify, Vercel and Render, are
built, and in `main` or on their way there. What is not proven by the evening of 3 January is switched off
and listed as planned.

**Second round, started on 1 January at 03:34 IST.** The owner asked for another look at what people want
from Dokploy and Coolify. The list with needs and tests is in the private pack. Each has a thread of its
own, and goes to the Engine Integrator after a review:

| Being built | State |
|---|---|
| Podnest's web server starts again by itself | 426, 431 |
| A message when a scheduled job fails | 423 |
| Repositories with Git LFS (large files) | 432 warns. The download itself is built, see above |
| Server disks stay free by themselves. Decided: on from the start, at 85% full, and never what cannot be built again | 444 |
| Messages before memory or processor time runs out | 443 |
| Messages before a certificate ends, or when a domain stops leading here | Being built, after 443 |
| Deploying new commits without a webhook, by looking for them | Built, no pull request yet |
| A port that is open only on the server itself | 429 |
| A terminal that stays open between tabs | The warning is in `main`, 437 is the rest |
| Clear reasons for missing files and download limits, and search engines | 439 |
| A note and an own icon on an app | 424 |
| Google Chat, 1Password, DNS at Hetzner and Hostinger | Being built, experimental |
| Previews of closed pull requests always go away | 435 |
| Asking before typed text is lost, choosing the copy on the Logs page | In `main` |

Keeping backups by day, week and month comes after the beta.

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
- Not tried on a real server: a restart, a second server, a separate build server, a tunnel without a public
  address, and the renewal of a certificate over DNS.
  Ubuntu 22.04, 24.04 and Debian 12 passed as played servers in containers.
- Five tests in `server_safety.rs` need Debian's package server, which many cloud machines block. The
  Dragonfly, libSQL and Railpack tests are ignored by default. Run all of them before the beta.
- Visitors over IPv6 are refused by an app with IP rules. Apps cannot reach addresses that have only IPv6.
- Changing a site can still lose a rare request on a busy server.
- Builds on GitHub's machines never ran in a whole real deploy: the test account has no free minutes left
  until January. Try again from 1 January.
- GitHub's full run takes about 24 minutes. The label `full check` on a pull
  request runs it there. Read each failure, it can be real.
- The newest public preview is **0.1.5-preview.4**, made from 5b7c245e on 1 January for Intel and ARM,
  with the downloads of the `podnest` program. It takes about 120 MB, the limit is 150 MiB. It holds
  everything up to engine batch 26. On the real server the update lost no visit, and 10 of 11 new features
  passed a real try: apps without a web page, private apps, a pasted Dockerfile, changes not live, the
  timeline, one-off commands, sleeping apps, a backup of one database in a Compose project, compression
  and the status page.
- **The check for security holes failed on the real server** with preview 4: its scanner ran out of memory
  while downloading. Leave it off until preview 5, which has the fix (442).
- Now and then a few engine tests hang on GitHub's machines. The Engine Integrator looks for the cause.
- The owner said yes to previews until the beta. The beta release itself needs its own yes.
- "Forgot password" was not tried with a real mail provider, and Podnest's own domains in the dashboard
  not with Let's Encrypt.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. Land core batch 49 and engine batch 30, then publish the fifth preview from that commit, update the test
   server, and try there what is new, first the check for security holes.
2. Try the build on GitHub's machines again on 1 January, between 06:10 and 06:45 IST. Do not update the
   test server in that time.
3. Then 408, 424, 439, 440, 443 and 444, each after its review.
4. Finish the second round: looking for new commits, messages about certificates, Git LFS, the new
   connections.
5. Try with real accounts what waits for the preview: GitHub's tests before a deploy, and the comment on a
   pull request. Both need two more rights for Podnest's app at GitHub, which only the owner can give.
   They were asked on 1 January.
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
