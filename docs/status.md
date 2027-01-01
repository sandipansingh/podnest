# Status: where the work stands

Last refreshed: **1 January 2027, 12:59 IST (07:29 UTC)**, at `main` 3389ad7e.
It is refreshed every hour while work is running. If this copy is old, look for an open pull
request titled `[docs] status`: it holds a newer one. GitHub always wins over this page.

> **Only one Claude account merges.** Since 1 January two accounts of the owner work at once. The **main
> project** reviews, merges and releases. The **helper account** builds on branches named `helper/...` and
> opens pull requests, and never merges. GitHub is the only link between them, so answer there.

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
| Deploys | From a public or private Git repository, a ready image or a local folder (`podnest up`). A Dockerfile pasted into the dashboard. Railpack, a Dockerfile, Nixpacks, Heroku's or Paketo's buildpacks, on the server, on another server that only builds, or on GitHub's machines, with own commands, output folder and a build without the cache, private images from a registry, also as the base of a Dockerfile, files dropped in the browser, a command before going live, settings in `podnest.toml`, file patches, rollback, also together with the database (SQLite too), deploys that undo themselves when errors rise (off by default), an alert when one fails, repair after a restart (16 cases tested), a list of what is saved but not live, a timeline of the app, quiet times without deploys, one planned deploy, and all apps of an environment at once. Every version has its own address, and old ones sleep until somebody visits |
| Git | Deploys on a push from 7 Git hosts, on a new tag or only for chosen folders, not for a commit that says `[skip ci]`, or by looking for new commits without a webhook (off by default), files from Git LFS, with the result shown at the Git host, and if a person wants it only after the tests at GitHub passed. Private submodules that a person names (not in Compose projects). Connecting GitHub in a few clicks, previews of pull requests and of every branch, also for Compose projects, with a copy of the database in which personal data is hidden, and with a comment on the pull request, a check if a connection works, deploy hooks |
| Domains | Own domains with proof of ownership and DNS checks, HTTPS, own certificates, one certificate for all addresses below the apps domain, a star such as `*.shop.com` for one app, compressed pages, blocking of bots, Cloudflare Tunnel, DNS records made by Podnest if a person chooses it, leading a path to another place, password, IP rules, headers, maintenance and error pages, login gate |
| Data | PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse, libSQL and SQLite, with tunnels to them. Encrypted backups and restores of databases and volumes, also into another service or a copy to work on, to a folder, S3, SFTP, WebDAV, Azure Blob Storage or Google Drive (both experimental), checked by restoring them, and kept by number, by age, or by day, week and month. A database's own settings, and its update to a newer version with a way back. Also one database inside a Compose project while it runs. Loading a dump from another server and downloading a backup. A database connects to an app in one step. Podnest also backs itself up, keeps good copies of its own SQLite database and notices at the start if it is damaged, and one command brings a lost server back |
| Apps | A note and an own icon. Public, private to the environment, or without any address (workers, bots). Volumes, ports (also only for the server itself), config files, server folders and a safe list of Docker options, stop, start and restart, sleep while nobody visits (off by default), one command in a fresh copy of an app (such as a migration), usage graphs for up to 30 days, several copies on one server, more of them while it is busy, restart of an app that hangs, newer versions of its image (all three off by default), live logs of databases, older logs that stay searchable for up to 30 days (off by default), the disk space of an app with a message or a stop, a look at files and a terminal in the container, which stays for 2 minutes without its page, graphics cards, sandboxes for code nobody checked (off by default) |
| Compose | Docker Compose projects from Git or pasted in, with pages, private images (also as the base of a Dockerfile), scheduled jobs, and updates without a stop for pages that keep no data. Export of a project to plain Compose files |
| One-click | 782 templates that passed a start test, and a team's own ones. Install and update, which goes back by itself if it fails, with new passwords for every install, private images, and the same tabs as apps |
| Projects | Environments, shared variables, tags, copying (also Compose projects), moving between environments and to another team, a map, export to a file and import of it, import from Dokploy and Coolify with their scheduled jobs (Coolify, switched off), Compose projects, Dockerfiles and empty volumes |
| Servers | Several servers over SSH, one app on several of them, moving services with their data, choosing the server of something new, CrowdSec, scheduled commands on a server, renting one at a cloud, monitoring, alerts (also to Slack, Discord and Telegram, and to Google Chat as an experiment, for the whole team or only some apps, also when a scheduled job fails, before memory, processor time or a certificate runs out, or when a domain stops leading here), a web server that starts again by itself, public status pages, a nightly look for known security holes in running apps (off by default), usage, a firewall for apps and builds on every server, firewall, SSH and update settings for every server, also Podnest's own, scans of images for known holes, GitHub Actions jobs on own servers, a terminal on a server itself (off by default) |
| People | Passwords, passkeys, two-factor codes (a team can require them), sign-in with Google, GitHub and others, OIDC, SAML, SCIM, teams, own roles, limits, API keys, invites, changing one's own name and email, "Forgot password" by email (off until an Owner chooses the email connection) |
| Control | Audit log, undo, a bin that empties itself after 7 days, plans that a person approves, MCP server for AI apps, an AI assistant with your own key or a saved connection |
| Connections | Git, DNS (Hetzner and Hostinger are experimental), clouds, log targets, image registries, AI providers, secrets from outside stores (1Password is experimental), which env vars of apps and Compose projects can point to |
| Tools | CLI (`up`, `dev`, `doctor`, `mcp`) with ready downloads for macOS, Linux and Windows, TypeScript SDK, Terraform, OpenTofu and Pulumi |
| Running it | Installer with one line and no questions, changing Podnest's own addresses later, also in the dashboard, updates that go back by themselves, release image, moving from SQLite to PostgreSQL, scheduled jobs in apps, log targets, request logs and visitor counts, disks that are cleaned from 85% on (on by default), safe behaviour on a full disk |
| Look | The approved look on all pages, and a sign-in page of our own |
| Website | [podnest.dev](https://podnest.dev) is live in its own layout, with docs. Every merge that changes `site/` goes live by itself. The line `curl -fsSL https://podnest.dev/install.sh \| sh` installs the preview |

It runs on a real ARM64 server with three apps, now as 0.1.5-preview.6, with real domains and Let's
Encrypt certificates, directly, behind Cloudflare and through a Cloudflare Tunnel, and with one
certificate for all apps from Cloudflare DNS. A push to a real GitHub repository was live there 8 seconds
later. **Everything else that talks to an outside service is experimental:** it was tested against
stand-ins, not with real accounts.

## In review

All branches start with `claude/project-thread-`; the table gives the end. "In batch" means that an
Integrator has already joined it and is testing it.

| Batch branch | Holds | State |
|---|---|---|
| `batch/work-44` (PR 507) | 500, 505 | Engine batch 37. The long tests passed, GitHub's full check runs until about 13:20 IST. **Lands next** |

Engine batch 36 and core batch 56 are in `main`. Two tests failed once earlier that morning, and nobody
knows why yet: `a_whole_project_follows_its_pull_request` in `compose_previews.rs` (the old version 5
seconds after a push) and `a_lowered_limit_does_not_stop_the_old_version_from_coming_back` in
`template_updates.rs` (a 502 after going back). Repeated on GitHub, they passed 60 of 60 and 15 of 15
times. Since 492 they print what Podnest, Docker and Caddy saw. If one fails again, read that log before
you start it again. Do not only make it wait longer.

| PR | Branch | What | Review | Next |
|---|---|---|---|---|
| 498 | `yqwt7j` | Deploy keys: an own SSH key for a private Git repository | A fix was asked for | Its author fixes it, then a second look, then core batch 57 |
| 500 | `mnhskl` | One-click services: a daily backup offered at the install, a memory setting, the right version of 12, Metabase and Deluge are back | Cleared | Engine batch 37 |
| 505 | `h270w9` | Two servers with different kinds of processor: a move is refused before anything stops | Cleared | Engine batch 37 |
| 506 | `it6c1i` | One line switches off a feature that is not ready, for seven features. All stay on for now | Draft | A review, then a batch |
| 508 | `0ragop` | Docs: what came after preview 6 | Only `site/` | Screens Integrator |
| 510 | `u5u2d0` | Messages about crashes, self-repair and failed backups name the project and link to the page | Not yet | A review, then a batch |
| 511 | `t8pdaq` | A busy registry is asked again, so an install does not end | Not yet | A review, then a batch |

**Jobs of the helper account.** Nobody else does these. A draft pull request from `helper/...` shows that a
job has begun:

1. A script that tests a real second server.
2. Enough memory for each one-click service, shown before the install. Starts when 500 is in `main`.
3. The browser tests in Safari's engine and in Firefox.
4. Backup and restore of a 20 GB volume.
5. Cleaning a real small disk at 85% full.
6. The command line tool, the SDK and Terraform against a real install.

## What is left

**Not in `main` yet.** The [roadmap](roadmap.md) names these, but `main` does not have them:

| What | State on 1 January, 13:00 IST |
|---|---|
| Deploy keys: an own SSH key for a Git repository | 498 |
| A backup plan that is made when a one-click service is installed | 500 |
| An off switch for features that are not proven by 3 January. Only Docker Swarm has one | 506, a draft |
| API-only mode | Being written, as a second pull request after the off switches |
| Two servers with different kinds of processor: say so before an app moves | 505 |

On 31 December at 22:45 IST the owner opened the scope for a list of new features that people ask other
platforms for, and approved all of it. The list and its order are in the private pack. Ideas marked "after
the beta" start after 4 January. All others, and all gaps against Dokploy, Coolify, Vercel and Render, are
built, and in `main` or on their way there, except what is listed above. What is not proven by the evening
of 3 January is switched off and listed as planned.

**Second round, started on 1 January at 03:34 IST.** The owner asked for another look at what people want
from Dokploy and Coolify. The list with needs and tests is in the private pack. Each has a thread of its
own, and went to an Integrator after a review.

All of this list is in `main`. Google Chat, 1Password and DNS at Hetzner and Hostinger are experimental:
they were never tried with real accounts.

**Also to do:**

- Docker Swarm is in `main`, switched off. The owner paused it on 31 December: it is planned for v1. Do not
  switch it on, and do not ask for servers.
- Templates: all 948 have a result. 782 work, 78 do not, and 88 were not tested, mostly because they want
  control over the server. Only those that work are listed.
- Trials with real accounts of outside services. Only GitHub, Let's Encrypt and Cloudflare
  (in front of a site, DNS, a tunnel) were tried. Waiting for GitHub's tests, the comment on a pull request
  and private submodules were not. The owner wants no test with a real GitLab account for now.

## Known gaps

- **GitHub's full check leaves out 64 tests**, because they are marked `ignored`: moving services (14),
  safety settings of a server (13), one app on several servers (10), a full disk, low memory and others.
  **On 1 January all of them passed** on 45d66546, on a machine of our own and partly on GitHub, and no
  fault was found in what the beta switches on. One Docker Swarm test, which is off, failed once in four
  tries. Four tests were wrong themselves and are corrected (495). These tests play several servers with
  Dockers on one machine, so they prove nothing about real distances, a real restart or a power cut. Run
  all of them again on the commit of the feature stop: the workflow `long`, and by hand those that need
  containers with full rights.
- One app on several servers, moves with data and backups of volumes were never tried on real servers. An
  app is offline while its volumes are copied.
- Graphics cards were never tried with a real card.
- Not tried on a real server: a restart, a second server, a separate build server, a tunnel without a public
  address, and the renewal of a certificate over DNS.
  Ubuntu 22.04, 24.04 and Debian 12 passed as played servers in containers.
- No backup ever went to a real storage account. Updates from previews 1, 2 and 4 straight to preview 6
  work in one step, with SQLite and with PostgreSQL, and so does going back. No visit to an app was lost
  in the update. Going back can cost an app that was deployed after the update about a second. Not tried
  on ARM or with real certificates.
- One-click services were start-tested outside Podnest, mostly on Intel, and without its limit of 1024 MB
  for each container. The 20 most used were now installed through Podnest on real Intel and ARM machines.
  With the fixes in 500 all 20 worked on ARM and 19 on Intel, where one download was refused. A start test
  of all 782 with the limit runs on GitHub until about 16:00 IST.
- Visitors over IPv6 are refused by an app with IP rules. Apps cannot reach addresses that have only IPv6.
- Changing a site can still lose a rare request on a busy server.
- A build on GitHub's machines worked in a real deploy on 1 January: live 39 seconds after the push. It
  was one small app with a Dockerfile. Larger ones were not tried.
- GitHub's full run takes up to 45 minutes, and a part is cut off after that: the log then ends with "The
  operation was canceled" and has no failed test. Since 448 the engine tests run in five parts. The label
  `full check` on a pull request runs it there. Read each other failure, it can be real.
- The newest public preview is **0.1.5-preview.6**, made from cff04f90 on 1 January for Intel and ARM. The
  downloads of the `podnest` program and the Git tag are from 4812570d, tried on five systems. It takes
  125 MB, the limit is 150 MiB. It holds everything up to engine batch 33 and core batch 53. The one-line
  install worked on six fresh servers.
- On the real server the update to it lost no visit to an app. Files from Git LFS with the real GitHub, and
  deploying all apps at once, passed there. Looking for new commits without a webhook was tried with the
  real GitHub on 1 January: a merge was found by the next look, was live 11 seconds after that look, and was
  deployed only once. The disk was never full enough to be cleaned. Going back to the version before was not
  tried.
- Previews of pull requests were tried with the real GitHub on 1 January, for an app and a Compose
  project: in under 40 seconds, and gone 3 seconds after closing. Only the comment on the pull request was
  not tried.
- **The check for security holes works on the real server** with preview 5: two checks of three apps, in 38
  and 34 seconds. In preview 4 its scanner can run out of memory, so leave it off there.
- Now and then a few engine tests hang on GitHub's machines. The Engine Integrator looks for the cause.
- The owner said yes to previews until the beta. The beta release itself needs its own yes.
- "Forgot password" was not tried with a real mail provider, and Podnest's own domains in the dashboard
  not with Let's Encrypt.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. Land engine batch 37.
2. Finish the review of 498. Review 506, 510 and 511, then join them.
3. Try a real restart, power cuts, a second server and the firewall on two rented servers. The plan is
   ready in the private pack. Renting costs money, so the owner has to say yes first.
4. Decide on the evening of 3 January which features are switched off.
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
