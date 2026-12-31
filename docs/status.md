# Status: where the work stands

Last refreshed: **31 December 2026, 12:26 IST (06:56 UTC)**, at `main` 8230a2e7.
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
| Git | Deploys on a push from 7 Git hosts, connecting GitHub in a few clicks, previews of pull requests, deploy hooks, deploys on a new tag or only for chosen folders |
| Domains | Own domains with proof of ownership and DNS checks, HTTPS, Cloudflare Tunnel, password, IP rules, headers, maintenance and error pages, login gate, and the pages for them |
| Data | PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse, libSQL. Encrypted backups and restores of databases, to a folder, S3, SFTP or WebDAV. Backups are checked by restoring them |
| Apps | Volumes, stop, start and restart, usage |
| Compose | Docker Compose projects from Git or pasted in, through the API. Export of a project to plain Compose files is built, but has no route yet |
| Projects | Environments, shared variables, tags, copying, moving between environments, a map, export to a file and import of it, import from Dokploy and Coolify |
| Servers | Several servers over SSH, renting one at a cloud, monitoring, alerts, usage, firewall for apps and builds, safety settings for other servers, scans of images for known holes, GitHub Actions jobs on own servers |
| People | Passwords, passkeys, two-factor codes, sign-in with Google, GitHub and others, OIDC, SAML, SCIM, teams, own roles, limits, API keys, invites |
| Control | Audit log, undo, a bin that empties itself after 7 days, plans that a person approves, MCP server for AI apps |
| Tools | CLI (`up`, `dev`, `doctor`, `mcp`), TypeScript SDK, Terraform, OpenTofu and Pulumi |
| Running it | Installer, updates that go back by themselves, release image, moving from SQLite to PostgreSQL, scheduled jobs in apps, one-click services, log targets, request logs and visitor counts, safe behaviour on a full disk |

It runs on a real ARM64 server with two apps, and has been updated there twice without downtime.
**Everything that talks to an outside service is experimental:** it was tested against stand-ins, not
with real accounts.

## In review

All branches start with `claude/project-thread-`; the table gives the end. "In batch" means that an
Integrator has already joined it and is testing it.

| Batch branch | Holds | State |
|---|---|---|
| `batch/engine-9` (PR 202) | 129, 165, 170, 184, 190, 194, 195, 199, 200, 205, part of 207, encryption and tunnels for databases, and the new sign-in page | Checks are running, also on GitHub. **Next to land** |
| `batch/screens-20` | The pages of the new look | Already joined into `engine-9` |

Two pull requests are in `main` but still show as open: 169 and 187.

| PR | Branch | What | Review | Next |
|---|---|---|---|---|
| 129 | `jnp2t6` | Compose: rights, limits, and its pages | Cleared | In batch |
| 165 | `fivuzq` | One message for an app that keeps crashing | Not a safety part | In batch |
| 170 | `klut1f` | Podnest's own backup, and a lost server | Cleared | In batch |
| 174 | `z39max` | Containers, files, web terminal | Cleared, small commits since | Next batch |
| 178 | `rmoudh` | Build apps on GitHub | Changes are made, **second look open** | Conflicts with `main` |
| 184 | `isg62a` | Visitors' address behind Cloudflare, fewer lost requests | Cleared | In batch |
| 188 | `ju87s6` | Passwords in broken Git addresses | Open | Ready to look at |
| 189 | `otjes7` | Own certificates | Reviewed, findings fixed | Next batch |
| 190 | `h270w9` | Firewall for other servers | Cleared | In batch |
| 194 | `6k3md5` | Database passwords out of command arguments | Cleared | In batch |
| 195 | `v7jybj` | The new look and the project page | Look approved by the owner | In batch |
| 196 | `ht9a3f` | Import Compose stacks and domains from Coolify and Dokploy | Second look asked for | Conflicts with `main` since 175 landed |
| 198 | `x7l5nb` | Move an app without volumes to another server | Changes made, second look open | Before 203 |
| 199 | `mbq1t7` | New look: databases | Screens | In batch |
| 200 | `i8u4zs` | New look: teams, keys, approvals, history, account | Screens | In batch |
| 201 | `bm92wu` | Go back to an earlier version with its database | Changes made, second look open | Must take the new command type of 194 |
| 203 | `vrlxez` | One app on several servers | Open | After 198. Conflicts with `main` |
| 204 | `odgj49` | An own address for each version, sleeping ones wake up | Changes made, second look open | On real domains only with the wildcard certificate |
| 205 | `mqxnnh` | New look: settings, and a page for GitHub runners | Screens | In batch |
| 206 | `4v122v` | Image registries and AI providers as connections | Cleared | Core lands it |
| 207 | `mk0nz2` | New look: deploys and logs | Screens | Five commits are not in the batch |

**Finished, pushed, but without a pull request:** `t8rnur` (AI assistant with the user's own key, cleared),
`5ss40h` (alerts to Slack, Discord and Telegram) and `zqznbt` (secrets from Azure Key Vault and Scaleway).
The last two need the experimental label and an Add-ons review.

**Pushed and not finished:** `cjsa4q` (sandboxes: built, not reviewed), `rpdila` (Nixpacks, Heroku and
Paketo: most samples build), `5gd05n` (Docker Swarm: its test on three servers does not pass yet),
`tvffq7` (installer), `alhsu6` (safety settings for Podnest's own server), and the new look for projects
(`sd55fm`), servers (`dhz3hp`) and domains (`gcy1es`).

## What is left

**Built or nearly built, not on GitHub yet.** The private pack has the code and its state.

| What | Waits for |
|---|---|
| Wildcard certificate for the apps domain (cleared) | 184, 189 |
| Private images from a registry | 206 |
| SQLite as a database type, with its page | `engine-9`, a review |
| Backups of volumes | `engine-9`, a review |
| Check and copies of Podnest's own SQLite database (reviewed) | `engine-9` |
| New look of the backup pages | `engine-9` |
| Copying Compose projects (cleared) | Nothing, needs a pull request |
| Pages for copying, tags, export and import | `engine-9`, a last look |
| Settings page for tags and folders | `engine-9` |
| Own secrets for each one-click install (cleared) | Nothing. Must land before any release |
| New look of the one-click pages | `engine-9` |
| Apps with graphics cards (the engine part is in `main`) | A second review |
| Terminal on a server | 174, a review |
| Page to choose the servers of an app | 203 |

**Being built:** moving databases, Compose projects and apps with volumes between servers (after 198),
firewall and SSH settings for Podnest's own server, CrowdSec, scheduled jobs on a server.

**Paused to free machines:** sandboxes, buildpacks and Swarm until the early afternoon, the docs until
18:00 IST. No page of the docs is written yet.

**Not started, or no owner seen:**

- The masked copy of the database for previews, and previews of a branch.
- Deploys that undo themselves when visitors' errors jump. `request_logs.deploy_id` was made for it.
- Export to Compose needs its route. Nothing blocks it once 129 is in.
- Private images in Compose files, and as the base image of a Dockerfile.
- Most templates: 956 are converted, 440 have a test result. Only tested ones may be listed. The workflow
  `templates` can now test the rest on GitHub. Start it by hand.

## Known gaps

- Volumes of apps are in no backup.
- Not tried on a real server: a restart, trusted certificates on a real domain, Ubuntu 22.04, Debian 12.
- Five tests in `server_safety.rs` need Debian's package server, which many cloud machines block. The
  Dragonfly, libSQL and Railpack tests are ignored by default. Run all of them before the beta.
- Visitors over IPv6 are refused by an app with IP rules.
- Changing a site can still lose a rare request on a busy server.
- **No full run on GitHub has passed yet.** For `core-25`, 7 test files failed there. Two are fixed; `host`,
  `routes`, `second_server`, `servers` and `template_updates` still fail there and pass on the
  Integrator's machine. There, 1,937 Rust tests and 139 browser tests passed, and 5 could
  not start (see above).
- The release workflow has never run. Publishing needs the owner's yes.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. Land `batch/engine-9` (202). Most other work waits for it.
2. Repair the five test files that fail only on GitHub's machines.
3. Next batch: 206, 174, 189, 188 and the rest of 207. Then 198, 203, 201 and 204.
4. Get second looks for 178, 196, 198, 201 and 204, and a first one for 188 and 203.
5. Open the pull requests that waited, as listed under "What is left", and give the last pages the new
   look: projects, servers, domains, backups, one-click services, previews.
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
