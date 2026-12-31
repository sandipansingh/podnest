# Status: where the work stands

Last refreshed: **31 December 2026, 19:30 IST (14:00 UTC)**, at `main` cfbc5ba8.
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

It runs on a real ARM64 server with two apps, now as 0.1.4, with real domains and Let's Encrypt
certificates, directly and behind Cloudflare. A push to a real GitHub repository was live
there 8 seconds later. **Everything else that talks to an outside service is experimental:** it was
tested against stand-ins, not with real accounts.

## In review

All branches start with `claude/project-thread-`; the table gives the end. "In batch" means that an
Integrator has already joined it and is testing it.

| Batch branch | Holds | State |
|---|---|---|
| `batch/work-16` (PR 308, "batch 14") | 268, 281, 295, 298, 299, 303, Swarm (an older state of 300) and the server part of 321 | 4 tests failed on GitHub, and their causes are known. **Next to land**, `main` is kept free for it |
| "Batch 15", not pushed yet | 293, 300, 307, 315, 316 | Being joined by the Engine Integrator |
| Screens batch 38, on `h5gm4o` | 325, and the docs page for the ready downloads | Being joined |

| PR | Branch | What | Review | Next |
|---|---|---|---|---|
| 268 | `6k3md5` | Ports, config files, server folders and Docker options for apps | Cleared | In batch 14. 3 of the 4 failed tests are its own |
| 281 | `mgfeyu` | A preview for every branch | Cleared | In batch 14 |
| 293 | `odgj49` | Deploys that undo themselves, and an alert when one fails | Cleared | Batch 15 |
| 295 | `vrlxez` | A test that the bin removes an app from all its servers | - | In batch 14 |
| 298 | `rmoudh` | Notice when GitHub ends a build without a word | Cleared | In batch 14. One of the 4 failed tests |
| 299 | `klut1f` | Work on a copy of a database | Cleared | In batch 14 |
| 300 | `5gd05n` | Docker Swarm, switched off | Cleared to land switched off | Batch 14 has it, its last fixes come in 15 |
| 303 | `rpdila` | Nixpacks, Heroku and Paketo tried on ARM | - | In batch 14 |
| 306 | `n1d0w2` | A Git connection says if it works and when its host last sent something | Not seen | Engine or Core batch |
| 307 | `alhsu6` | The firewall lets in the servers of the same Swarm | Cleared | Batch 15 |
| 315 | `sd55fm` | Pages for ports, config files, folders and options | Screens | Batch 15, after 268 |
| 316 | `mk0nz2` | Show that a version was undone, and why | Screens | Batch 15, after 293 |
| 317 | `jnp2t6` | Words on the Compose pages, a test of moves | - | Next batch |
| 319 | `i8u4zs` | Backups say when they were restored, right steps for a lost server | Screens | Screens batch |
| 320 | `4v122v` | Private images in one-click services | Cleared | Next batch |
| 321 | `isg62a` | DNS records for people's domains, if a person chooses it | Cleared but for a last look | Its server part is in batch 14 |
| 322 | `z39max` | A server terminal that cannot open says why | Cleared | Next batch |
| 323 | `0ragop` | Docs: where the server terminal does not work | - | The Screens Integrator lands it alone |
| 324 | `gcy1es` | The page for 321 | Draft | After 321 |
| 325 | `dhz3hp` | Move a service to another server from its settings | Screens | In screens batch 38 |

## What is left

**Built, not on GitHub yet.** The private pack has the code and its state.

| What | Waits for |
|---|---|
| Masked copy of the database for previews (cleared) | 281 and 299 |
| Private base images for Compose projects that build from a Dockerfile | A review and a pull request |
| A clear reason when a machine keeps containers away from the server itself | 307 |
| Check and copies of Podnest's own SQLite database (reviewed) | Core lands it. It conflicts with `main` in `start.rs` now |

**Being built since this evening:**

- Apps without a web page (workers, chat bots), and apps that only their neighbours can reach.
- Changing the dashboard's own domain on a page in Settings. It must stay out of `main` until the second
  preview is published.

**Found by comparing Podnest with Dokploy, Coolify, Vercel and Render.** The owner wants nothing left out.
The private pack has the full table of 28 gaps with sizes. These come first,
and nobody was building them when this page was written:

- Choose the server when making an app, database, Compose project or one-click service. The API can do it.
- Domains, logs and a terminal on the page of a one-click service. The API can do the first two.
- Logs of databases, and usage graphs for each service. Only servers have graphs now.
- Connect a database to an app in one step, and give an app its own address and commit as env vars.
- A build command field, a message when a deploy worked, a deploy without the build cache.
- **A separate build server does not exist**, but `site/src/data/features.json` lists one.
  Correct that line, and "usage graphs", soon: the website is public.

**Also to do:**

- Swarm stays switched off until it was tried on real servers, with the firewall of 307.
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
- The first public preview, **0.1.5-preview.1**, is published for Intel and ARM. Known fault: after some use
  it can take about 170 MB, not 150. The second one measured 138 MB on Intel. Its release run measures ARM.
- The downloads of the command line are out as 0.1.5-preview.2. The server's second preview is being
  built and tested on GitHub from 23e403bc. It is published only if every test passes.
- The owner said yes to previews until the beta. The beta release itself needs its own yes.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. See that the `release` run on 23e403bc is green and 0.1.5-preview.2 is published. Then start the workflow
   `install`, which tries it on fresh servers, and update the test server to it.
2. Repair the 4 tests of `batch/work-16`, run the full check again and land it.
   Nothing else lands before it.
3. Land batch 15, then 306, 317, 320, 321, 322 and 324. The Screens Integrator lands 319, 323 and 325.
4. Open the pull request for the masked copy as soon as 281 and 299 are in `main`.
5. Close the gaps listed above, the first ones first, and correct the two lines on the website.
6. Finish the tests on real domains (wildcard, tunnel) once the test server has the second preview, and the
   build on GitHub's machines from 1 January.
7. Keep the docs and `site/src/data/features.json` in step with what lands.
8. After the feature stop: run every ignored test, the 15 checks under "Done means" in the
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
