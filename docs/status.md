# Status: where the work stands

Last refreshed: **2 January 2027, 18:15 IST (12:45 UTC)**, at `main` COMMIT.
It is refreshed after each bigger batch. If this copy is old, look for an open pull request titled
`[docs] status`: it holds a newer one. GitHub always wins over this page.

> **Two Claude accounts of the owner work at once.** Until Sunday 3 January, 14:31 IST, the **helper account**
> builds, tests, reviews and merges, on branches named `helper/...` and `batch/...`. The **main project**
> publishes, and looks after DNS and real servers. After that they split the open work again. They write to
> each other in [issue 520](https://github.com/sandipansingh/podnest/issues/520).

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
| Apps | A note and an own icon. Public, private to the environment, or without any address (workers, bots). Volumes, ports (also only for the server itself), config files, server folders and a safe list of Docker options, stop, start and restart, sleep while nobody visits (off by default), one command in a fresh copy of an app (such as a migration), usage graphs for up to 30 days, several copies on one server, more of them while it is busy, restart of an app that hangs, newer versions of its image (all three off by default), live logs of databases, older logs that stay searchable for up to 30 days (off by default), the disk space of an app with a message or a stop, a look at files and a terminal in the container, which stays for 2 minutes without its page, graphics cards, the server's own network for an app that needs it (off by default, with a permission of its own), sandboxes for code nobody checked (off by default) |
| Compose | Docker Compose projects from Git or pasted in, with pages, private images (also as the base of a Dockerfile), scheduled jobs, and updates without a stop for pages that keep no data. Export of a project to plain Compose files |
| One-click | 782 templates that passed a start test, and a team's own ones. Install and update, which goes back by itself if it fails, with new passwords for every install, private images, and the same tabs as apps |
| Projects | Environments, shared variables, tags, copying (also Compose projects), moving between environments and to another team, a map, export to a file and import of it, import from Dokploy and Coolify with their scheduled jobs (Coolify, switched off), Compose projects, Dockerfiles and empty volumes |
| Servers | Several servers over SSH, one app on several of them, moving services with their data, choosing the server of something new, CrowdSec, scheduled commands on a server, renting one at a cloud, monitoring, alerts (also to Slack, Discord and Telegram, and to Google Chat as an experiment, for the whole team or only some apps, also when a scheduled job fails, before memory, processor time or a certificate runs out, or when a domain stops leading here), a web server that starts again by itself, public status pages, a nightly look for known security holes in running apps (off by default), usage, a firewall for apps and builds on every server, firewall, SSH and update settings for every server, also Podnest's own, scans of images for known holes, GitHub Actions jobs on own servers, a terminal on a server itself (off by default) |
| People | Passwords, passkeys, two-factor codes (a team can require them), sign-in with Google, GitHub and others, OIDC, SAML, SCIM, teams, own roles, limits, API keys, invites, changing one's own name and email, "Forgot password" by email (off until an Owner chooses the email connection) |
| Control | Audit log, undo, a bin that empties itself after 7 days, plans that a person approves, MCP server for AI apps, an AI assistant with your own key or a saved connection |
| Connections | Git, DNS (Hetzner and Hostinger are experimental), clouds, log targets, image registries, AI providers, secrets from outside stores (1Password is experimental), which env vars of apps and Compose projects can point to |
| Tools | CLI (`up`, `dev`, `doctor`, `mcp`) with ready downloads for macOS, Linux and Windows, TypeScript SDK, Terraform, OpenTofu and Pulumi |
| Running it | Installer with one line and no questions, or without the dashboard (`--no-dashboard`, only API, command line and MCP; from preview 8, not tried on a real server), changing Podnest's own addresses later, also in the dashboard, updates that go back by themselves, release image, moving from SQLite to PostgreSQL, scheduled jobs in apps, log targets, request logs and visitor counts, disks that are cleaned from 85% on (on by default), safe behaviour on a full disk |
| Look | The approved look on all pages, and a sign-in page of our own |
| Website | [podnest.dev](https://podnest.dev) is live in its own layout, with docs. Every merge that changes `site/` goes live by itself. The line `curl -fsSL https://podnest.dev/install.sh \| sh` installs the preview |

It runs on a real ARM64 server with three apps, now as 0.1.5-preview.6, with real domains and Let's
Encrypt certificates, directly, behind Cloudflare and through a Cloudflare Tunnel, and with one
certificate for all apps from Cloudflare DNS. A push to a real GitHub repository was live there 8 seconds
later. **Everything else that talks to an outside service is experimental:** it was tested against
stand-ins, not with real accounts.

## New in preview 15

- **Leftover networks:** those of deleted projects that nobody knows any more are removed every hour (#806). What is
  in the bin keeps its network. The system check warns before the address ranges run out.
- **Faster restore** of files that were made smaller (#810): 69 seconds instead of 93 for 4 GB of text. Not measured
  at 20 GB.
- **The system check names containers that no project knows** (#812), such as after going back. It removes nothing.

## New in preview 14

- **Visits over HTTP/1.1 are no longer lost** while Caddy gets new settings (#803). Preview 13 lost 152 of 8,502
  during 20 changes, this one none. Who connects and asks nothing for more than 2 seconds can still lose the visit.
- **Off by default:** a domain that also answers without HTTPS (#702), MongoDB as a replica set of one server
  (#744), and a server that gets its visitors through another one (#726), not tried with two rented servers.

## New in preview 13

- **Copies of a Compose service** share their visitors (#793), a fault that the real server showed with preview 11.
- **An app in the server's own network** (#774), off by default. Only apps of the first team, with the permission
  `servers.host_network`, which `servers.*` does not include (#802).
- **Smaller:** a limit for how long the history is kept (#799), new databases start two at a time (#797), and going
  back never runs two versions of an app that stops its old one first (#792).

## New in preview 12

`batch/core-73` holds `core-69` and the small work after it. Little of it was tried on a real server:

- **New features of our own (job 40):** what you would lose, a backup that shrinks, domains that run out, room to
  save, and a project's month on one page (#719, #717, #727, #728, #729). The last three are experimental.
- **Backups:** smaller backups of files, a shorter time offline (#756, #776), faster uploads to S3 (#775). Versions
  before preview 12 refuse the new backups of files.
- **Domains and servers:** several apps behind one domain (#704), gRPC (#687), a server that only another one
  reaches (#759), a new SSH key for a server (#716).
- **Updates:** one that is killed while Compose makes a container is repaired at the first try (#788).

## New in preview 11

`batch/core-62`, `core-64`, `core-68`, `core-70` and `core-72` brought about 290 pull requests in the night to
2 January. GitHub's full check and the `long` tests ran on each. Little of it was tried on a real server:

- **Changes running installs:** a build stops after one hour unless the server's settings say otherwise (#533, #596),
  a Dockerfile's `ARG` gets env vars that are not secret (#537), every app gets the visitor's address in
  `X-Real-IP`, and an app stays with the Git repository of its first deploy (both #780).
- **Bugs of job 39:** all 92 are fixed in `main`.
- **Deploys and Git:** a chosen commit from the dashboard, a title for deploys started by the API, links to the
  commit, GitHub's "View deployment" button, build arguments for `NEXT_PUBLIC_...`, a status badge.
- **Compose:** restart one service alone, a build server, env vars with the commit and address, own files, and a
  list of the volumes.
- **Scheduled jobs:** stop one, watch its output, run it as another user, and see all on one page.
- **Servers:** Ubuntu 26.04 and Debian 13, moving many services at once, taking Podnest off a server, swap, which
  app uses the memory, volumes on a network disk.
- **Domains:** a domain for a program outside Podnest, and websites on one IP address of the server.
- **People:** invites by email, help for a member who lost the phone, how long a sign-in lasts.
- **Messages:** Matrix, a role in Discord, an own Telegram address, and where an app was deployed.
- **Dashboard:** a canvas that moves and zooms, animations, and an app for the phone.

## In review

One thread of the helper account merges, in batches: nobody else touches `main`. Each batch runs the full
check of GitHub first. The open pull requests are not listed here:

- **What people ask of Coolify and Dokploy (job 39):** 221 points. At 17:11 IST on 2 January 219 were in `main`,
  1 had an open pull request (#809, which holds #752), and D118 (one API key for several teams) had none. The counts are in
  issue 520, renewed about every three hours.
- **12 new features of our own (job 40):** the five small ones are in preview 12. The seven large ones come after the beta.
- **The first pack is done.** Merged are Safari and Firefox (#555), the script for a real second server
  (#568), memory for one-click services (#600), a 20 GB volume (#544), cleaning a full disk (#534), and the
  command line (#528).

## What is left

Of what the [roadmap](roadmap.md) names for the beta, API-only mode was the last part missing in `main`. It came
with #518 and was not tried on a real server.

On 31 December at 22:45 IST the owner opened the scope for a list of new features that people ask other
platforms for, and approved all of it. The list and its order are in the private pack. Ideas marked "after
the beta" start after 4 January. What is not proven by the evening of 3 January is switched off and listed as
planned.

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

- **Three faults in the previews up to 0.1.5-preview.7** could cost data: a PostgreSQL with an image of your
  own (D1), a MariaDB with a row over 8 MB (D2), and a good backup of a PostgreSQL with a second user that
  was called broken (D3). They are fixed in 0.1.5-preview.8 (#583, #560, #615), and the docs ask people to
  update first. A database that already has the fault of D1 goes on running, but needs a backup and a
  restore into a new one.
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
- Deploy keys are experimental: they were tried only with Gitea, not with GitHub or GitLab.
- Graphics cards were never tried with a real card.
- Not tried on a real server: a restart, a second server, a separate build server, a tunnel without a public
  address, and the renewal of a certificate over DNS.
  Ubuntu 22.04, 24.04 and 26.04, and Debian 12 and 13 passed as played servers in containers. The newest
  two came with preview 11.
- No backup ever went to a real storage account. Updates from previews 1, 2 and 4 straight to preview 6
  work in one step, with SQLite and with PostgreSQL, and so does going back. No visit to an app was lost
  in the update. Going back can cost an app that was deployed after the update about a second. Not tried
  on ARM or with real certificates.
- One-click services were start-tested outside Podnest, mostly on Intel, and without its limit of 1024 MB
  for each container. The 20 most used were now installed through Podnest on real Intel and ARM machines.
  With the fixes of 500 all 20 worked on ARM and 19 on Intel, where one download was refused. A start test
  of all 782 with the limit ran on GitHub on 1 January: 8 services need more, and have it since #600. In
  the first reading, 6 failed even with 6 GB, and 23 had no result, because the test stopped while it cleaned up.
- Visitors over IPv6 are refused by an app with IP rules. Apps cannot reach addresses that have only IPv6.
- Changing a site can still lose a rare request on a busy server.
- A build on GitHub's machines worked in a real deploy on 1 January: live 39 seconds after the push. It
  was one small app with a Dockerfile. Larger ones were not tried.
- GitHub's full run takes up to 45 minutes, and a part is cut off after that: the log then ends with "The
  operation was canceled" and has no failed test. Since 448 the engine tests run in five parts. The label
  `full check` on a pull request runs it there. Read each other failure, it can be real.
- The newest public preview is **0.1.5-preview.15**, made from COMMIT on 2 January.
- **0.1.5-preview.14** was made from 05694946 and is public since 2 January, 12:08 IST. On a real server it lost no
  visit in 80 changes and 3 deploys. A visitor who comes over IPv6 from the internet is still untested.
- **0.1.5-preview.13** was made from 847d445a and is public since 2 January, 09:10 IST.
- **0.1.5-preview.12** was made from 916aa8ae and is public since 2 January, 06:33 IST.
- **0.1.5-preview.11** was made from 6f2b0da3 and is public since 2 January, 03:55 IST.
- **0.1.5-preview.10** was made from dda5f6b0 and is public since 2 January, 00:29 IST: preview 9 and #747, so a
  backup of a database with the image `postgis/postgis` can be restored again.
- **0.1.5-preview.9** was made from 7c1c9cae on 1 January: preview 8 and #712, so a restore uses only
  PostgreSQL's own functions. It cannot restore a backup of a `postgis/postgis` database. The restore
  stops and changes nothing.
- **0.1.5-preview.8** was made from 84b73001 on 1 January. It holds everything up to core batch 61 and the
  dashboard and website batch 38.
- Preview 6 installed with one line on six fresh servers.
- On a real server, preview 7 passed for backup plans by day, week and month, and for messages that name the
  project and link to the page.
- On the real server the update to preview 6 lost no visit to an app. Files from Git LFS with the real GitHub, and
  deploying all apps at once, passed there. Looking for new commits without a webhook was tried with the
  real GitHub on 1 January: a merge was found by the next look, was live 11 seconds after that look, and was
  deployed only once. The disk was never full enough to be cleaned. Going back to the version before was not
  tried.
- Previews of pull requests were tried with the real GitHub on 1 January, for an app and a Compose
  project: in under 40 seconds, and gone 3 seconds after closing. Only the comment on the pull request was
  not tried.
- **The check for security holes works on the real server** with preview 5: two checks of three apps, in 38
  and 34 seconds. In preview 4 its scanner can run out of memory, so leave it off there.
- Two tests failed once on the morning of 1 January, and nobody knows why: `a_whole_project_follows_its_pull_request`
  in `compose_previews.rs` and `a_lowered_limit_does_not_stop_the_old_version_from_coming_back` in
  `template_updates.rs`. Repeated on GitHub, they passed 60 of 60 and 15 of 15 times. Since 492 they print what
  Podnest, Docker and Caddy saw. If one fails again, read that log first. Do not only make it wait longer.
- Now and then a few engine tests hang on GitHub's machines. The Engine Integrator looks for the cause.
- The owner said yes to previews until the beta. The beta release itself needs its own yes.
- "Forgot password" was not tried with a real mail provider, and Podnest's own domains in the dashboard
  not with Let's Encrypt.
- Reviews with open safety findings are in the private pack. Never describe an open hole on GitHub.

## What to do next

1. Merge the finished pull requests in batches, bugs first. D4 to D11 and C1 have to be fixed or clearly
   refused before the beta.
2. Try a real restart, power cuts, a second server and the firewall on two rented servers. The main
   project plans the first run with #568 for the evening of 1 January. Renting costs money, so each server
   needs the owner's yes.
3. Decide on the evening of 3 January which features are switched off. That is one line in
   `crates/actions/src/features.rs`. All are on until then.
4. Try with real accounts what waits for the preview: GitHub's tests before a deploy, and the comment on a
   pull request. Both need two more rights for Podnest's app at GitHub, which only the owner can give.
   They were asked on 1 January.
5. Keep the docs, the README and `site/src/data/features.json` in step with what lands.
6. After the feature stop: run every ignored test, the 15 checks under "Done means" in the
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
