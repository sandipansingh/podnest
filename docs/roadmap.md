# Podnest roadmap: every feature, all free

What Podnest will do and in what order. The feature list was checked against the public feature
lists and docs of Dokploy, Coolify, Temps, CapRover, Easypanel, Railway, Render and Vercel between
27 and 31 December 2026.

Status: approved by the owner on 31 December 2026. The scope is locked: new ideas go to
[later.md](later.md).

## Rules

1. **Nothing is paid.** No license key and no paid folder, ever.
2. **Reuse with credit, within the license.** Never from Dokploy's `/proprietary` folders. See the
   reuse rule in the [design](design.md).
3. **Light by default.** A part that is not switched on uses no memory. Podnest's own
   always-on parts stay under 150 MB together, not counting Docker.
4. **Every area first, every option second.** Each area launches working, with its most used
   options. More options of the same kind are small add-ons behind one shared interface.
5. **The dashboard uses the same API everyone else gets.** The CLI, SDK and AI tools are then
   thin layers.
6. **The scope is locked.** New ideas go to [later.md](later.md).

## Schedule

The owner's Claude plan runs until **5 January 2027**; the exact hour is not known, so launch is
planned for 4 January and 5 January is spare. The weekly usage limit resets on **Sunday
3 January at 2:30 PM** (owner's time), which gives a fresh allowance for the last two days.

| Dates | Work | Threads |
|---|---|---|
| 31 Dec | Foundation: repo, data structure, shared rules, test setup, and one app deploying end to end. Beside it, everything that does not need the base, and each further job as soon as its part of the base is merged | No limit |
| 1 – 3 Jan | Stages 1 to 5, split by area and into small jobs, all at once | No limit |
| 3 Jan, evening | Feature stop. Whatever does not pass its own test is switched off | Coordinator and owner |
| 4 Jan | Full test on the owner's server, security check, fixes, demo, then launch | 4 to 6 |
| 5 Jan | Spare time for launch bugs | As needed |

**In the beta:** all of stages 1 to 5. The owner asked for every Dokploy and every Coolify
feature. On 30 December this list was checked again against the page lists of both projects'
public docs, and the gaps were added (marked **Added**).

Each feature carries one of two labels, shown in the dashboard and docs:

- **Stable:** passes its automatic test and was tried on a real server.
- **Experimental:** passes its automatic test, but not yet tried with a real account or
  server.

A feature that does not pass its own test is switched off and listed as planned. Nothing is
faked to fill the list.

**If something has to give,** this is the order of importance: stage 1; stage 2; stage 3 with
services; "Must have at launch"; previews; the rest of stage 4; stage 5 from the top. Nothing
lower on that list may delay something higher.

**Stage 6's bigger products** start only if stages 1 to 5 are merged and passing before the
feature stop.

## How the work is split

The work runs in a Claude Code project. The project conversation is the coordinator, and each
engineer is a thread with its own machine and its own branch. The owner set no limit on threads: a job
starts as soon as the part it needs is merged. Every job, what it waits for, who owns which folder, and
when it counts as finished is in [areas.md](areas.md).

Merging is what limits the speed. So small pull requests are merged in batches: test several
together, and split the batch only if it fails. Three lanes do this side by side, and a lane that falls
behind gets another Integrator.

The coordinator hands out work and tracks it. It sees what threads report, not every step, so
the merging and testing is done by the Integrator threads.

1. **Foundation first.** A job starts only when the part it needs is merged and tested.
2. **Own folders only.** A thread that needs a change elsewhere asks the coordinator.
3. **Shared parts change only through an Integrator:** data structure, API description,
   permission and audit code.
4. **Small merges, at least daily.** A branch merges only when its tests pass.
5. **Security-sensitive code gets a second reader** who did not write it: sign-in, roles,
   secrets, and anything that touches Docker.

## Must have at launch

Services, MCP and CLI were named by the owner on 31 December. The rest are the reasons to choose
Podnest over Dokploy or Coolify. Both projects' public docs were searched for each one.

| Feature | Ours | Dokploy and Coolify docs |
|---|---|---|
| **Undo anything** | Every settings change can be reversed from its audit record. Deleted projects, apps and databases wait 7 days in a bin | No undo for changes found. Coolify shows old and new values, and says deleting a configuration cannot be undone |
| **MCP with a human in control** | The AI prepares a plan, a person approves it in the dashboard, then it runs and can be undone. The server enforces this, not the AI app. Safe actions can be allowed in advance | Both have a good MCP server with permissions. Dokploy's built-in one cannot delete services or projects. Coolify needs `confirm=true`, which the AI app sends itself |
| **CLI for daily work** | `up` deploys a local folder without Git, `dev` runs an app locally with its settings and a private tunnel to its database, `doctor` finds and fixes server problems | Both have a CLI that covers their API. Dokploy can deploy an uploaded `.zip` from the dashboard. These three commands were not found |
| **Services that update safely** | One-click services arrive with a health check and backups on. An update takes a backup first, checks the result, and goes back if it broke | Large template collections. Coolify backs up itself before its own updates. The same for services was not found |
| **Backups that prove themselves** | Each backup is restored and checked automatically | Dokploy's guide tells the owner to test restores by hand |
| **Previews with real data, safely** | Each pull request gets a masked copy of the database | Not found |
| **Deploys that undo themselves** | Watches real visitor errors for 10 minutes after going live | Dokploy can go back when a health check fails during a deploy. Watching live errors was not found |
| **Rollback that knows about the database** | Notices when a deploy changed the database, saves a copy first, and offers code only or code and database | Coolify's docs say rollback does not reverse migrations and ask the user to check by hand. Dokploy's rollback page does not mention databases |
| **Leave any time** | Export a project as plain Docker Compose files that run without Podnest | Dokploy exports projects for import into Dokploy |
| **Company features free** | SSO with SAML, SCIM, custom roles, audit log kept forever | Dokploy: paid license. Coolify: SAML and SCIM not found, audit log kept 90 days |

"Not found" means not in the pages searched, not proof that it does not exist.

## Checklist

**New** marks what this comparison added.

### Stage 1: Deploy

- Deploy from GitHub on push, with the result shown on the commit
- Builds with Railpack (Node, PHP, Python, Go, Ruby and more), a Dockerfile, or as a static site;
  **Added:** Nixpacks as an option, for people moving over with apps that rely on it
- Build on this server or on GitHub's machines
- **New:** app settings for root folder (monorepos), start command and port
- **New:** stop a running build, not only a queued one; restart an app
- No downtime without setup; health check path adjustable
- One-click rollback without rebuilding
- An address for every deploy, asleep when idle
- Automatic HTTPS, custom domains, redirects, wildcard through Cloudflare
- Encrypted env vars
- Live build and app logs
- Owner, Admin and Member roles, two-factor codes, audit records
- **New:** reset a password from the server's terminal; clean uninstall command;
  **Added:** reset two-factor or the owner's email there, automatic updates, go back a version
- Full-disk protection
- **Added:** restart and crash recovery: interrupted builds run again by themselves, and one message
  says what came back

### Stage 2: Teams

- Company login: OIDC and SAML, forced SSO, SCIM
- Login gate in front of any app
- Custom roles, access per project, several teams
- **New:** sign in with Google or GitHub, see and end sessions, hand over ownership;
  **Added:** GitLab, Microsoft, Bitbucket, Discord and Infomaniak sign-in
- Passkeys
- Audit log screen with search and export, kept forever
- Resource limits members cannot raise
- Own name, logo and colors
- API keys and generated API docs
- **New:** deploy hooks, a private link that triggers a deploy from any other tool
- Deploys that undo themselves when real errors jump

### Stage 3: Data

- PostgreSQL, MySQL, MariaDB, MongoDB, Redis, libSQL; **Added:** Valkey, KeyDB, Dragonfly,
  ClickHouse, SQLite, and encrypted (TLS) database connections
- **New:** own database image or settings, optional outside access, password change
- **New:** S3-type file storage in one click
- Volumes, ports and private networks; **Added:** single-file and folder mounts, extra Docker options
- **New:** command to run before a deploy goes live, such as database migrations
- **Added:** database saved before a deploy changes it, and a rollback that can include it
- Backups of databases, volumes and Podnest: scheduled, encrypted, restorable
- **New:** backup to SFTP and WebDAV as well as S3-type storage
- Every backup restored and checked automatically
- Docker Compose from Git or pasted in
- Templates converted from Dokploy's (MIT) and Coolify's (Apache 2.0) collections, each one
  start-tested before it is listed
- Environments: production, staging and others; duplicate, export, import
- **New:** different access per environment, such as locking production
- Variables shared across a project or environment
- **New:** tags for finding and deploying apps in groups
- Move in from Dokploy, then Coolify

### Stage 4: Reach

- GitLab, Gitea, Forgejo, Bitbucket, any Git address, Docker image, file upload;
  **Added:** deploy keys, manual webhooks
- **New:** Azure DevOps, private image registries, deploy on a Git tag
- **New:** build only when chosen folders change
- Heroku and Paketo buildpacks
- Preview per pull request, with a private masked copy of the database
- **New:** preview for a branch
- Several servers over SSH, separate build server; **Added:** SSH without the root user
- **Added:** a separate build queue per server, with a setting for how many builds run at once
- **Added:** create a server from the dashboard at Hetzner, DigitalOcean, Vultr or Hostinger, with
  start-up scripts
- **Added:** PostgreSQL as Podnest's own database, and a command to move there from SQLite
- **Added:** Cloudflare Tunnel built in, for servers with no public address
- **New:** one app on several servers with traffic shared between them
- Cron jobs in apps, Compose services and on servers
- CPU, memory, disk and network per app; request logs; alerts
- **New:** uptime checks
- **New:** visitor analytics from request logs, with no script on the site
- Containers, images, volumes, file browser, web terminal
- **New:** one page with every deploy across all projects; **Added:** a visual map of a project
- Own certificates, password protection, header and path rules
- **New:** allow or block by IP address, maintenance page, own error pages
- Email, Slack, Discord, Telegram and webhook notifications

### Stage 5: Integrations

In order of priority:

1. MCP server: moved up, see "Must have at launch"
2. CLI: moved up, see "Must have at launch"
3. **New:** settings as a file in the repo
4. AI assistant with the user's own key: explains failed deploys, drafts a setup
5. Secrets from Vault or OpenBao, Infisical, AWS Secrets Manager, Doppler; **Added:** AWS
   Parameter Store, Azure Key Vault, Scaleway, Phase
6. Log and metric export: OpenTelemetry, Loki, Prometheus; **Added:** Axiom, New Relic,
   CloudWatch, own Fluent Bit settings
7. **New:** server safety: firewall, Fail2ban, SSH settings, system updates, image scans that can
   block a risky deploy; **Added:** CrowdSec
8. DNS records in Cloudflare and Route 53; **Added:** DigitalOcean, OVHcloud, Porkbun, Infomaniak
9. Teams, Mattermost, Ntfy, Gotify, Pushover, Lark and Resend notifications
10. TypeScript SDK, API-only mode
11. Move an app between servers
12. File patches at build time
13. Sandboxes
14. Docker Swarm stacks and high availability
15. Terraform, OpenTofu and Pulumi
16. GPU apps
17. **Added:** run GitHub Actions jobs on the user's own servers

### Stage 6: After the beta

**First:** a Tailscale guide; more secret stores, DNS providers and log destinations; more templates; status
pages; gradual rollout to a share of visitors; point-in-time database recovery, replicas and
connection pooling.

**Bigger, each a product of its own:** error tracking that accepts Sentry SDKs, session
replay, feature flags, transactional email, functions, queues and long-running workflows,
image resizing, attack protection and rate limits, AI gateway, automatic scaling, plugins, importers for CapRover, Heroku, Railway and
Vercel.

## Not possible with code alone

- **A worldwide network like Vercel's.** It needs servers in many countries. Users can put
  Cloudflare in front.
- **Security certificates** such as SOC 2. Auditors certify an organization, not a repo.
- **A hosted version.** Possible later, but it is a business to run, not a feature.

## Done our own way

- **Routing is Caddy only.** Coolify also offers Traefik and Nginx. Ours covers the same jobs
  (custom certificates, headers, password protection, load balancing) through one proxy, which
  is lighter and easier to test.
- **Templates are tested before they are listed.** A converter reads both collections, then every
  template is started and checked automatically. Those that fail are left out until fixed.

## What stands out

| | Ours | Seen elsewhere |
|---|---|---|
| Price of SSO with SAML, SCIM and custom roles | Free | Dokploy: license. Temps: Premium covers SSO, SCIM and audit features. Coolify: SAML and SCIM not found |
| Smallest server | 1 GB, building on GitHub | Dokploy 1 GB without building there, 2 GB with; Temps 4 GB, Easypanel 2 GB, CapRover 1 GB |
| Waiting deploys survive a restart of Podnest | Yes, and interrupted builds run again | Dokploy cancels running ones and clears waiting ones. Coolify marks both as failed |
| Backups restored and checked automatically | Yes | Not found in any list read |
| Preview with a masked copy of the database | Yes | Not found in the self-hosted tools read |

"Not found" means it was not in the public pages read, not proof that it does not exist.

## What could stop this

- **Usage limits.** The owner reports plenty left, with a reset on 3 January. The build
  environment cannot see the numbers. With no limit on threads, the weekly allowance can run out
  before the reset, and then everything stops until then. So the most important work starts first,
  and the owner looks at the numbers every evening.
- **Real accounts.** Integrations can be tested against stand-ins, but some only prove
  themselves with a real account. Untested ones are labelled "experimental".
- **Merging.** Many threads produce work faster than it can be combined and tested. If finished
  pull requests wait longer than an hour, another Integrator joins.
- **Building on a moving base.** Jobs start before the whole foundation is done, so a change to a
  merged interface costs many threads time. Those interfaces are written down in the foundation plan,
  and changing one needs the coordinator.
- **After 5 January** the owner continues without Claude, so later work depends on the owner
  and contributors. This is why order matters more than the total.
