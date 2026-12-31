# Status: where the work stands

Last refreshed: **31 December 2026, 14:41 IST (09:11 UTC)**, at `main` f0ed4815.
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
| Deploys | From a public or private Git repository, a ready image or a local folder (`podnest up`). Railpack or a Dockerfile, on the server or on GitHub's machines, a command before going live, settings in `podnest.toml`, file patches, rollback, also together with the database, repair after a restart (16 cases tested) |
| Git | Deploys on a push from 7 Git hosts, on a new tag or only for chosen folders, with the result shown at the Git host. Connecting GitHub in a few clicks, previews of pull requests, deploy hooks |
| Domains | Own domains with proof of ownership and DNS checks, HTTPS, own certificates, Cloudflare Tunnel, password, IP rules, headers, maintenance and error pages, login gate |
| Data | PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse, libSQL, with tunnels to them. Encrypted backups and restores of databases, to a folder, S3, SFTP or WebDAV, checked by restoring them. Podnest also backs itself up |
| Apps | Volumes, stop, start and restart, usage, a look at files and a terminal in the container, moving an app without volumes to another server |
| Compose | Docker Compose projects from Git or pasted in, with pages. Export of a project to plain Compose files, through the API |
| One-click | Install and update, which goes back by itself if it fails, with new passwords for every install |
| Projects | Environments, shared variables, tags, copying (also Compose projects), moving between environments, a map, export to a file and import of it, import from Dokploy and Coolify with their Compose projects |
| Servers | Several servers over SSH, renting one at a cloud, monitoring, alerts (also to Slack, Discord and Telegram), usage, a firewall for apps and builds on every server, safety settings for other servers, scans of images for known holes, GitHub Actions jobs on own servers |
| People | Passwords, passkeys, two-factor codes, sign-in with Google, GitHub and others, OIDC, SAML, SCIM, teams, own roles, limits, API keys, invites |
| Control | Audit log, undo, a bin that empties itself after 7 days, plans that a person approves, MCP server for AI apps, an AI assistant with your own key |
| Connections | Git, DNS, clouds, log targets, image registries, AI providers, secrets from outside stores (Azure and Scaleway are the newest) |
| Tools | CLI (`up`, `dev`, `doctor`, `mcp`), TypeScript SDK, Terraform, OpenTofu and Pulumi |
| Running it | Installer, updates that go back by themselves, release image, moving from SQLite to PostgreSQL, scheduled jobs in apps, log targets, request logs and visitor counts, safe behaviour on a full disk |
| Look | The approved look on most pages, and the sign-in page |
| Website | [podnest.dev](https://podnest.dev) is live, with docs. Its install command stays off until the release |

It runs on a real ARM64 server with two apps, now as 0.1.3, with real domains and Let's Encrypt
certificates, directly and behind Cloudflare. **Everything else that talks to an outside service is
experimental:** it was tested against stand-ins, not with real accounts.

## In review

All branches start with `claude/project-thread-`; the table gives the end. "In batch" means that an
Integrator has already joined it and is testing it.

| Batch branch | Holds | State |
|---|---|---|
| `batch/work-11` | 189, 210, 215, 217, 220, 221, 222, 226, 232, and all of `screens-25` | Checks are running, also on GitHub. **Next to land** |
| `batch/screens-25` | The new look for servers, alerts, connections, files, terminal, copies, tags and imports | Already joined into `work-11` |

| PR | Branch | What | Review | Next |
|---|---|---|---|---|
| 189 | `otjes7` | Two fixes for own certificates | Cleared | In batch |
| 203 | `vrlxez` | One app on several servers | Open | Fit it to the newest `main` |
| 204 | `odgj49` | An own address for each version, sleeping ones wake up | Cleared | Needs a small addition because of 201, then 219 for real domains |
| 210 | `alhsu6` | Firewall, SSH and updates on Podnest's own server | Cleared by two threads | In batch |
| 215 | `tvffq7` | Bring a lost server back with one command | Cleared | In batch |
| 217 | `sd55fm` | New look: apps, env vars, settings, bin | Screens | In batch |
| 219 | `isg62a` | One certificate for all addresses below the apps domain | Cleared | After `work-11` |
| 220 | `4w3vae` | Graphics cards for apps | Cleared | In batch |
| 221 | `6k3md5` | SQLite as a database type | Server part cleared | In batch |
| 222 | `h270w9` | Try again until another server has its firewall | Small fix | In batch |
| 226 | `dhz3hp` | New look: servers, alerts, connections | Screens | In batch |
| 227 | `klut1f` | Backups of volumes, and restoring into another service | **Not cleared**, changes asked for | Conflicts with `main` |
| 230 | `x7l5nb` | Move services with their data to another server | Cleared by the Docker thread | Next batch |
| 231 | `i8u4zs` | Pages for backups of volumes, and for sandboxes | Draft | Together with 227 |
| 232 | `4v122v` | Private images from a registry | Cleared | In batch |
| 236 | `rpdila` | Build with Nixpacks, Heroku and Paketo | Cleared by reading | Next batch |
| 238 | `gcy1es` | Which Cloudflare token and which addresses work | Small texts | Ready |
| 240 | `fq6un4` | Results of 418 start tests of templates | Open | Ready to look at |
| 243, 244 | `13qthl`, `os6nhg` | Website and docs | - | The Screens Integrator lands these alone |

**Pushed and not finished:** `cjsa4q` (sandboxes: built, being tested with the newest `main`, no review
yet), `5gd05n` (Docker Swarm: its test on three servers does not pass yet), `jnp2t6` (private registries in
Compose projects, after 232).

## What is left

**Built or nearly built, not on GitHub yet.** The private pack has the code and its state.

| What | Waits for |
|---|---|
| CrowdSec, and scheduled commands on Podnest's own server | 210, a review |
| Terminal on a server (cleared) | 210 |
| Going back to an earlier version with a SQLite file | 221 |
| Databases always take a chosen image from its registry | 221, a review |
| `podnest-admin change-domain`, to change Podnest's own addresses | 215 |
| Volumes of apps in the imports from Coolify and Dokploy | Nothing, needs a pull request |
| Check and copies of Podnest's own SQLite database (reviewed) | Nothing. Core lands it |
| Scheduled jobs in Compose projects | 232 |
| Page to choose the servers of an app | 203 |

**Not started, or no owner seen:**

- The masked copy of the database for previews, and previews of a branch.
- Deploys that undo themselves when visitors' errors jump. `request_logs.deploy_id` was made for it.
- Buttons in the dashboard for moving to another server, for the Compose export and for graphics cards.
- Private images as the base image of a Dockerfile.
- Templates: 956 are converted. In `main` 279 pass their start test, and 658 of 948 do with PR 240. Only
  those that pass are listed.

## Known gaps

- Volumes are in no backup until 227 lands.
- Not tried on a real server: a restart, a tunnel, a certificate over DNS, a deploy from a real GitHub
  repository, a second server. Ubuntu 22.04, 24.04 and Debian 12 passed as played servers in containers.
- Five tests in `server_safety.rs` need Debian's package server, which many cloud machines block. The
  Dragonfly, libSQL and Railpack tests are ignored by default. Run all of them before the beta.
- Visitors over IPv6 are refused by an app with IP rules.
- Changing a site can still lose a rare request on a busy server.
- GitHub's full run now works and takes about 23 minutes. It was green for the last Core batch. Put the label
  `full check` on a pull request to run it there.
- The release workflow has never run. Publishing needs the owner's yes.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. Land `batch/work-11`. Most other work waits for it.
2. Next batch: 219, 230, 236, 238, 240, and 204 with its small addition. Then 203.
3. Finish the review of 227, then land it together with 231.
4. Get reviews for sandboxes (`cjsa4q`) and for what the table above names, and open those pull requests.
5. Finish the tests on real domains and with a real GitHub repository.
6. Start what has no owner, first the "Must have at launch" rows of the [roadmap](roadmap.md).
7. Keep the docs in step with what lands, and publish the website again.
8. After the feature stop: run every ignored test, the 15 checks under "Done means" in the
   [design](design.md), switch off what fails, then ask the owner before publishing.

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
