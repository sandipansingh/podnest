# Podnest design: stage 1, Deploy

The full design of the first stage: how Podnest deploys an app, switches versions, rolls back,
survives a restart and keeps secrets safe. The later stages build on it.

Status: approved by the owner on 31 December 2026. Nothing has been built yet.

Related: [roadmap](roadmap.md) (every feature and the dates), [decisions](decisions.md) (what was
chosen and why), [architecture](architecture.md) (diagrams), [data model](data-model.md),
[API](api.md).

Items marked **(call)** are the author's decisions, open to correction. Everything
else comes from the conversation with the owner.

## Why this exists

The owner wants their own platform in the class of Dokploy and Coolify, giving a
Vercel-like experience on servers people control, fully open source. Its difference:
**features that Dokploy sells under a license are free here**, with no license key and
no paid folder. It must run well on small and large servers without losing features.

Podnest is due for a public beta on 4 January 2027, and one person must be able to look after
it afterwards.

## Where stage 1 fits

See the [roadmap](roadmap.md) for all six stages and every feature. This document covers
only stage 1.

**Schedule.** The core of stage 1 (one app deploying end to end) is due 31 December, the rest
2 January. If it slips, cut in this order: two-factor codes, waking old deploys by URL (rollback stays), ARM64. Never cut: no-downtime switching,
rollback, permission checks, audit records, encrypted secrets. **(call)**

Each later stage gets its own design. Stage 1 lays foundations for them only where
adding them later would hurt; those places are named below.

## Goals

1. One command installs Podnest on a fresh Ubuntu 22.04/24.04/26.04 or Debian 12/13 server
   (x86-64 or ARM64). 1 GB RAM is enough for small apps built on GitHub. 4 GB is
   recommended for building on the server.
2. From an empty dashboard to a live HTTPS site: connect GitHub, pick a repo, click Deploy.
3. A push to the production branch goes live without a single failed request, with no
   health check setup by the user.
4. Every deploy has its own URL (needs a Cloudflare DNS token, see HTTPS). Rollback takes
   seconds and never rebuilds a kept deploy.
5. Every change is permission-checked and recorded in the audit log from the first release.
6. Podnest's always-on parts use under 150 MB together when idle, not counting Docker.

## Non-goals for stage 1

Pull request previews, more than one server, databases, Docker Compose, SSO, SCIM,
custom role editing, an audit log screen, Git hosts other than GitHub, a CLI, API keys,
serverless or edge functions.

**Saved files are also out.** Files an app writes to its own disk are lost on the next
deploy, so uploads and SQLite do not persist. The new-project screen says so. Persistent
storage arrives in stage 3 with databases, because it changes how deploys switch over.
**(call)**

## Anti-goals (these would make it a failure even if it works)

- Any feature behind a license key, or any non-open-source folder in the repo.
- Anything reused against its license (see the next section).
- Hosted sites going down because the dashboard is down or updating.
- Phoning home. There is no telemetry.
- A codebase one person cannot maintain.

## Reuse rule

On 31 December the owner lifted the earlier "copy nothing" rule. Code, templates and ideas from
Dokploy and Coolify may now be reused where the license allows. Licenses read on 31 December:

| Source | License | May we reuse it? |
|---|---|---|
| Coolify | Apache 2.0 | Yes, with credit |
| Dokploy, outside `/proprietary` folders | Apache 2.0 | Yes, with credit |
| Dokploy's templates repo | MIT | Yes, with credit |
| Dokploy's `/proprietary` folders | Dokploy Source Available License | **No.** Production use needs a paid agreement with Dokploy |

- **Never open Dokploy's `/proprietary` folders (call).** The features sold under a license are
  built by us from public standards (SAML, OIDC, SCIM) and public docs. This protects the
  project's main promise: those features are free here, and legally so.
- **Give credit.** `THIRD_PARTY.md` lists each reused file or group: where it came from, the exact
  commit, and its license. Copyright notices stay. Changed files say they were changed.
- **Not covered by those licenses:** the names and logos of both projects. The dashboard also
  keeps its own look, because it should be recognizable as its own product **(call)**.
- Their server code is TypeScript and PHP, so it serves as a reference for ours, not as code to
  paste into Rust.

## Approaches considered

| Approach | Trade-off |
|---|---|
| **From scratch on Docker (chosen)** | Small enough for one person to understand, runs on a cheap server. Multi-server support must be built later. |
| From scratch on Kubernetes | Multi-server and scaling mostly included. Heavy to install, hard to debug, eats the schedule. |
| Fork Coolify or Dokploy | Most features on day one. Rejected: it would stay on Node.js or PHP instead of Rust, and be their product with a new name. |

Within the chosen approach:

- **Rust for the server.** The owner's preference, and the right fit for the low-spec goal.
  Idle test programs measured on 27 December: Rust with SQLite 3 MB, Next.js 120 MB,
  Postgres 37 MB. Real programs will use more. The cost: slower to write, and the owner
  maintains Rust as well as TypeScript, so the Rust stays simple and well documented.
- **Dashboard in TypeScript and React, sent as plain files (call).** It runs in the
  visitor's browser, so the server does no rendering work.
- **SQLite by default, PostgreSQL as a choice, for Podnest's own data only (call).** Changed on
  30 December after the owner asked for no compromise on the architecture. SQLite needs no
  separate program, which suits small servers. PostgreSQL suits large installs, heavy writing and
  running the dashboard on several servers later. The choice is made at install, and one command
  moves the data from SQLite to PostgreSQL. K3s, Grafana and Gitea offer the same kind of choice;
  Grafana and Gitea advise against SQLite for large installs.

  Tested on 30 December: 1,000,000 rows, one CPU core, 2 writers and 4 readers at once. The two test
  programs differ, so read this as a rough comparison.

  | | Safe writes/s | Page reads/s | Errors |
  |---|---|---|---|
  | SQLite | 870 | 7,100 | 0 |
  | PostgreSQL 17 | 1,790 | 4,270 | 0 |

  SQLite also passed its integrity check after 10 of 10 hard kills in the middle of writing. A
  deploy needs a handful of writes, so both are far above what Podnest needs.

  The cost: every database test runs on both, and the few parts that must differ (claiming a job
  from the queue, blocking edits to audit records) are written twice. Queries are typed but not
  checked against a real database while compiling, so those tests are what catches mistakes.
- **No Redis (call).** Each job it would do is covered: hot data is kept in the program's own memory,
  the job queue is in the database, live logs stream straight from `engine`, sign-in limits are
  counted in memory, and load balancing with health checks is Caddy's job. Users can still run
  Redis, Valkey, KeyDB or Dragonfly for their own apps.

  - **Queue:** `web` saves a job in the database and tells `engine` over their internal
    connection. `engine` also checks for waiting jobs every few seconds, so a lost message delays
    a job but never loses it. Waiting deploys survive a restart or a crash.
  - **Live logs:** Docker → `engine` → `web` → the browser over one open connection. Build logs are
    also saved as they arrive, so reopening the page shows everything from the start.
  - **When this would change:** only if several copies of the dashboard run at once. PostgreSQL can
    pass messages between them, so Redis would still not be needed.
- **Usage numbers and request logs are kept apart (call),** in a second SQLite file or separate
  PostgreSQL tables, and saved in batches, because they are written
  constantly and must never slow down a deploy or a sign-in.
- **Caddy for routing instead of Traefik (call).** Both are mature. Caddy gets HTTPS certificates
  by default and takes route changes through its API without downtime, putting the old settings
  back if new ones fail. Nothing that faces the internet needs access to Docker. Idle memory is
  small for both (Caddy 11 MB, Traefik 20 MB in a test on 30 December), so memory is not the reason.
- **Railpack for builds (call)** when a repo has no Dockerfile. It detects the framework.
  Nixpacks can be chosen instead.
- **Sign-in in Rust, company login separate (call).** Passwords, sessions and two-factor
  codes use established Rust libraries. Rust's SAML libraries are still early, so stage 2's
  SSO runs as a small TypeScript helper that starts only when SSO is switched on.

### Libraries (call)

Versions checked on 30 December 2026.

| Job | Library |
|---|---|
| Web server and API | axum 0.8, tokio 1 |
| Database access | SeaORM 2, one codebase for SQLite (WAL mode) and PostgreSQL |
| Keeping hot data in memory | moka 0.12 |
| API description | utoipa 6, generated from the code, so it cannot drift from the API |
| Talking to Docker | bollard 0.22 |
| Other servers over SSH | russh 0.67 |
| Company login (OIDC), passkeys | openidconnect 4, webauthn-rs 0.6 |
| SAML helper | node-saml 5, started only when SAML is on |
| Command line tool | clap 4 |
| MCP server | rmcp 3 |
| Dashboard | React 19, Vite 8, TypeScript 7, TanStack Router and Query, Tailwind CSS 4 |
| Dashboard's API client | openapi-typescript 7 and openapi-fetch, generated from the API description |
| Web terminal | xterm.js 6 |

### Small and large servers

The owner's rule: supporting small servers must not weaken anything. Every feature is available
on every server, and nothing in the design is a "lite" version. Only the defaults follow the
server's size, and all can be changed:

| | Small (1–2 GB) | Large |
|---|---|---|
| Podnest's own database | SQLite | SQLite, or PostgreSQL if chosen |
| Builds | On GitHub | On the server, several at once |
| Old deploys kept awake | Few | Up to the limit the owner sets |
| Extra parts (SSO helper, log export) | Start when switched on | Same |

A heavy app or database still needs the memory it needs. A small server cannot change that, and
the dashboard says so before starting something that will not fit.

## What the user sees

**Install**

```
curl -fsSL https://podnest.dev/install.sh | sudo bash

  Dashboard domain:  deploy.example.com
  Apps domain:       apps.example.com

  Add these DNS records, then press Enter:
    A   deploy.example.com   203.0.113.10
    A   *.apps.example.com   203.0.113.10

  Ready: https://deploy.example.com/setup?token=...
```

- A domain is required **(call)**. Without one there is no HTTPS, and signing in over
  plain HTTP would expose the password that controls the server.
- The one-time setup link stops a stranger from claiming a fresh install.

**Project page**

```
my-shop                                   [Visit]  [Redeploy]
Live: https://shop.com · my-shop.apps.example.com
      main · a1b2c3d · "Fix cart" · 4 min ago

Deploys
  ● Live     a1b2c3d  Fix cart         42s   my-shop-k3x9q2mf7a.apps.example.com
  ○ Asleep   9f8e7d6  New header       51s   my-shop-p7w2c4nd1b.apps.example.com   [Roll back]
  ✕ Failed   1234abc  Try new font     12s                                         [Logs]

Tabs: Deploys · Logs · Environment · Domains · Settings
```

**Screens:** setup, sign-in, project list, new project (pick repo, confirm settings),
project page with the tabs above, deploy page (live build log and status), instance
settings (GitHub, domains, members).

The look is the owner's to judge: the first working screen goes to them before the rest
are styled.

## How a deploy works

1. **Push.** GitHub calls the webhook. The signature is verified, repeat deliveries are
   ignored, and a deploy is created for the exact commit. Only pushes to the production
   branch deploy in stage 1. GitHub does not resend missed webhooks, so on start Podnest also checks each production branch and deploys any commit it missed.
   Podnest's access is only for the repository itself, because whoever can push writes the addresses
   of its Git submodules. So they must be public, or a person who may use the connection names their
   repositories in the app's settings. Podnest signs in only at the address of a named one, which
   comes from the Git host. The code of forks never gets one.
   A service can follow tags instead, such as `v*`. Then the highest version deploys, and not the
   tag that was pushed last, so a fix for an old version does not replace a newer one. With a
   branch as well, only tags on that branch count. A service can also watch some folders. Then a
   push only deploys if one of them changed since the live version. A newest commit with `[skip ci]`,
   `[ci skip]`, `[no ci]`, `[skip cd]` or `[skip deploy]` in its message is not deployed either; the
   next one without it brings its changes along. Tags always deploy.
   With a connection, the Git host shows next to a commit how its deploy went. Everyone who can
   read the repository then sees the names of the project, environment and app, and the address of
   the dashboard. Why a deploy failed is not sent.
2. **Queue.** One build at a time by default **(call)**, because small servers run out of
   memory. A newer push cancels older deploys of the same app that are still queued. Users can
   also stop a running build, and after an hour (a setting of the server) Podnest stops it. A
   deploy that only waits for its app to answer gives its place to the next one, so an app that
   hangs does not stop the others. The deploys of one app still run one after the other. If 3
   deploys of one team wait for their apps on a server (or as many as it builds at once, if
   that is more), its next ones wait too, so one team cannot take all places **(call)**. A
   waiting deploy says what it waits for, and names only what its reader may see. After a crash
   a deploy starts over and needs a place again.
3. **Build.** On this server or on GitHub (see Where builds run). On this server, builds run
   in a BuildKit container with its own memory limit, so a build that runs out of memory
   fails alone and cannot take down a live site. It starts for a build and stops when the
   queue is empty. Clone the commit with a short-lived GitHub token. Use the repo's
   Dockerfile if there is one, otherwise Railpack. Env vars are passed as build secrets, so they are
   not stored in image layers. Frameworks still put public ones (such as `NEXT_PUBLIC_*`)
   in the browser code, as designed. Dockerfile builds receive secrets only where the
   Dockerfile asks for them, which the docs explain. Env vars that are not secret also reach its
   `ARG` lines; for a secret one, the build log says what to write instead.
4. **Start.** Run the image in a new container next to the current one, with `PORT` set.
5. **Check.** Wait up to 60 seconds for the port to open and for `GET /` to answer with
   anything below 500. The path, port and timeout can be changed; the default needs no
   setup.
6. **Switch.** Point production at the new deploy, then let the old container finish its
   open requests for 30 seconds before it goes to sleep.
7. **Failure at any step** leaves the live site untouched and shows the reason and log.

Deploy states: `queued → building → starting → checking → ready`, or `failed` or
`canceled`. "Live" is not a state. It is the project's pointer to one ready deploy.

### App settings

Root folder (for repos holding several apps), production branch, start command, port, health
check path, memory limit, and where to build. All have working defaults. An app can be
restarted without a deploy.

### Where builds run

Building is the heaviest thing Podnest does. Even an empty Next.js app peaked at
487 MB in our test. Each app picks one:

- **This server.** The default with 4 GB RAM or more.
- **GitHub.** The default below 4 GB. The user adds one small workflow file, which the
  dashboard fills in and opens on GitHub ready to save. GitHub builds the image and sends
  it straight to Podnest, with no image registry in between. The workflow proves which
  repo it is with GitHub's signed identity token, and receives the build's env vars the same
  way, so no secret is stored on GitHub. The UI mentions that GitHub limits free build
  minutes for private repos.
- **A build server.** Another connected server that may build apps. Podnest picks one that the
  team may use and that has the same kind of processor as the app's server, and prefers one that
  runs no apps. The code goes there over SSH, and the finished image goes straight to the app's
  server. Podnest takes only the image itself from there, because the server can belong to a team:
  the image gets its name here, and there are limits on what the server may answer. A build waits in
  the queue of the build server, so it holds up nobody else, and ends after an hour at the latest.
  The code, the env vars for builds and the logins for private base images go to that server, and
  whoever is its administrator can read them. If the build server is lost, the deploy fails with the reason and
  the site stays. If Podnest's own server has the role "build" switched off, a build server builds
  every app and Compose project.

If the workflow file is missing or GitHub has not delivered within 30 minutes, the deploy
fails with the reason.

### Project address

Every app gets a stable address, `<app>.<apps domain>`, that always shows the live
deploy. Custom domains do the same. Both follow the pointer on deploy and rollback.

### Deploy URLs and sleeping

- Address: `<app>-<10 random characters>.<apps domain>`, sent with a header asking
  search engines not to index it. Anyone with the link can open it until the login gate
  arrives in stage 2; the UI says so.
- A small server cannot run every old deploy at once, so deploys that are not live sleep
  (container stopped, image kept). Opening the URL shows a short "waking up" page, starts
  the container and loads the site. It sleeps again 30 minutes after waking **(call)**.
- At most 5 non-live deploys are awake at once, fewer when memory is short **(call)**; the
  oldest sleeps first.
- An old deploy wakes with the env vars it was built with, which are production ones. The
  docs warn about apps that run jobs or migrations on start.
- Images are kept for the live deploy and the last 10 ready ones. A person can choose another number
  for the install or one app. When a disk is 85% full, `engine` makes room: first leftovers and the build
  cache, then the oldest versions that a commit can bring back. The live one and the one before stay.
  Older URLs show "expired", and can be rebuilt from the commit.

### Rollback

- Moves the pointer to an earlier deploy, waking and checking it first.
- A deploy keeps the env vars it was built with, so rolling back restores those too.
  That counts also for values from a secret store: they are read once at the start of a deploy and
  saved with it, encrypted. If the store does not answer, the deploy fails and the site stays.
  Only the address of a connected database is read again, see "Secrets".
- After a rollback, new pushes still build but do not go live until the user presses
  "Resume automatic deploys" **(call)**. Otherwise the next push could bring the bug back.
- **Resume** asks: publish the newest ready build now, or wait for the next push.
- **Redeploy** rebuilds the chosen deploy's commit with today's env vars and goes live,
  because the user asked for it directly. It does not end the pause. **(call)**
- If the image is gone, the deploy is rebuilt from its commit, and the screen says it will take longer.

**Apps that may run only once.** Normally the old version runs until the new one works. An app that
locks its files, or a chat bot, can have the switch `stop_first` (off by default): the live version
stops right before the new one starts, and starts again if that one fails. The same when going back.
A version that could not go live is not started at all, and a visit wakes no earlier version.

**When the database changed too** (arrives with databases in stage 3, planned here because it
shapes the deploy steps):

- If an app has a "run before going live" command, such as a migration, its database is saved just
  before the command runs. If the command fails, the deploy never goes live.
- Many apps change their database when they start instead. Podnest compares the database's
  structure before and after each deploy, so it notices those as well. Saving a copy before every
  deploy is a switch, with the size and time shown.
- Rolling back past such a change asks first. **Code only** is the default. **Code and database**
  returns the database to the saved copy, shows how much newer data would be lost, and saves the
  current database first, so this can be undone too. **(call)**
- Podnest never moves a database back by itself, because that would delete new data.
- Automatic undo after live errors first starts the old deploy and checks it against today's
  database. If the old one fails too, the new one stays live and the owner is told.
- It is a switch of each app (`undo_on_errors`), off by default, and needs the app's request log. For
  10 minutes Podnest compares the server errors (status 500 and above) of the new version with those
  of the version before in the hour before. "Clearly more" means at least 20 requests and 10 errors,
  in at least four quarters of a minute and still in the last minute, at least 5% of the requests,
  more than three times as often as before, and more than chance explains. So an app with few
  visitors stays as it is. **(call)**
- It does not go back if the database's structure is not the same any more, or if Podnest cannot read
  it. Then it only tells the team. Changed data in the same structure is not noticed.
- This holds only for a database that Podnest runs in the same environment. With any other database it
  goes back, unless a command ran before going live. So an app with a database elsewhere should leave
  the switch off if its versions change the structure when they start.
- Automatic deploys go on afterwards, so the repair goes live as usual. Each deploy is judged once,
  and a version that somebody chose is never judged.
- Limits: apps only, not Compose projects. Whoever can cause many server errors in an app on
  purpose can also cause this, so it is not for apps where one address fails for anybody who asks.
- Files in volumes are not rolled back with the code. They are restored from a volume backup.

## Parts

**(call)** Each part runs as a Docker container, listed in one Compose file in `/opt/podnest`. Data
lives in `/var/lib/podnest`.

| Part | Job | Access |
|---|---|---|
| `web` | Serves the dashboard and API, handles sign-in and GitHub's messages. Writes to the database and queues work. | Database. **Never** the Docker socket. |
| `engine` | Builds, runs, checks, routes, sleeps and wakes. Streams container logs to `web` over a Unix socket that no app can reach. | Database, Docker socket, Caddy admin socket |
| `caddy` | HTTPS and routing | Ports 80 and 443 |
| `buildkit` | Builds images. Off unless building. | Only `engine` can reach it |

- `web` and `engine` are one Rust program started in two modes. They stay separate because
  `web` faces the internet, so a hole in it must not directly give control of Docker, which
  would mean control of the server.
- The database is one SQLite file both can open, or PostgreSQL. It also holds the job queue.
- The dashboard has no private back door: it uses the same HTTP API that API keys, the CLI
  and AI tools will use later. **(foundation)**
- The terminal of a server itself is off by default, and `engine` checks that by itself, so access to
  its socket alone opens no shell. `web` can write to the database, though: whoever takes over `web`
  completely could switch it on.
- Caddy's admin API uses a Unix socket shared only with `engine`. App containers share a
  network with Caddy, so a network port would let them rewrite routes. `engine` listens on a Unix
  socket too, shared only with `web`.
- Each environment of a project has its own Docker network, and Caddy joins every one of them.
  Projects cannot reach each other, Podnest's database or `engine`. Docker runs out of
  addresses after about 30 networks with its default settings, so `engine` gives each network a
  small range of its own (a `/26` from `10.211.0.0/16`, room for 1,024). **(call)**
- Apps and builds never reach the server's own programs or the address where a cloud hands out its
  keys. Only apps of the first team, whose owner owns the server, reach other machines in the
  server's private network, but not its previews, which may run a stranger's code. Builds never do,
  because all teams share the builder, so a private registry or package server inside that network
  does not work in a build. `engine` names each network's bridge after what it may reach, and
  firewall rules on the server go by that name. **(call)**
- Before Docker downloads an image, `engine` checks where its registry is: never on this server, and
  in the private network only for the first team. **Known limit:** Docker looks the name up again by
  itself and follows where the registry sends it. So somebody with their own registry and DNS server
  can still make Docker ask a private address. They never see the answer.
- Apps and builds never reach the server's own programs or the address where a cloud hands out its
  keys. Only apps of the first team, whose owner owns the server, reach other machines in the
  server's private network, but not its previews, which may run a stranger's code. Builds never do,
  because all teams share the builder, so a private registry or package server inside that network
  does not work in a build. `engine` names each network's bridge after what it may reach, and
  firewall rules on the server go by that name. **(call)**
- Before an image is downloaded, `engine` checks where its registry is: never on this server, and
  in the private network only for the first team. Docker itself downloads only for the first team,
  from big known registries and from private ones. Everything else is downloaded by the builder,
  behind the firewall. **(call)**
- App containers run without extra privileges and with a memory limit: 1 GB, or half the
  server's memory if that is less, and adjustable **(call)**.
- Sandboxes run code that nobody checked. They are off by default, and their limits and what they
  cannot promise are in [sandboxes.md](sandboxes.md).
- `engine` reaches Docker through one server interface with a local implementation.
  Stage 4 adds an SSH one. **(foundation)**

### Restarts, crashes and power cuts

The database holds what should be running. On start, and every minute, `engine` compares it with
Docker and Caddy and repairs differences.

**Sites come back first, without us.** Docker restarts the live containers and Caddy reloads its
last saved routes (`--resume`), so hosted sites do not wait for `web` or `engine`. Tested on
30 December by killing Docker and every container: the site answered 1.4 seconds after Docker
started, and a sleeping deploy stayed asleep. A real server also needs time to boot.

| What happened | What Podnest does |
|---|---|
| Restart during a build | Puts the build back in the queue by itself. After two interrupted tries it stops and reports, so a build that crashes the server cannot do it forever |
| Restart during the switch | The database says which deploy is live; routes are corrected to match |
| Deploys were waiting | They are saved, so they run |
| A push arrived while down | Production branches are checked on start; missed commits are deployed |
| A scheduled backup was missed or cut off | Runs once after start. A half-written backup is deleted, never offered for restore |
| A user's scheduled task was missed | Skipped by default, can be set to run late |
| An app started before its database | The app is restarted until the database answers, then counted as healthy |
| Many apps start at once on a small server | Memory limits and swap apply. Builds wait until live sites are healthy |
| A volume's disk is not mounted yet | A marker file is checked first. The database is not started on an empty folder |
| Podnest's database is damaged | It is checked on start. If damaged, Podnest stops and offers the latest good copy, while sites keep running |
| Restart during a Podnest update | Returns to the version and database copy from before the update |
| Certificates | Stored on disk, so a restart does not request new ones |
| The server's address changed | Asked for once after each start of the server, unless switched off, and compared with DNS. The owner is warned |
| A container keeps crashing | Restarts slow down, and the owner is told with the last log lines |
| Another managed server restarts | Shown as offline, checked again when it answers, owner told if it stays away |
| The server is lost for good | One command restores Podnest and its backups on a new server |

After every restart the owner gets one message: when it happened, what came back, and what needs
attention.

**Updates.** One command updates `web` and `engine` and migrates the database after saving
a copy of it. Hosted sites are not touched. Caddy is updated separately and only when
needed, because replacing it interrupts traffic for a few seconds; the command says so and
asks first.

**Uninstall.** One command removes Podnest. It asks separately about hosted apps and
their data, and keeps them unless told otherwise.

**Memory.** The installer adds 2 GB of swap when a server has none and less than 4 GB RAM.

**Full-disk protection.** App logs have a size limit and rotate. Unused images and build
cache are removed after each deploy. The dashboard warns at 80% full and shows what is using
the space. Builds stop before the last 2 GB, so Podnest can always save its own data. If something
else fills the disk, Podnest says so, and gives up 256 MB that it kept back, so that containers can
still start. Sites go on, and what could not run comes back once there is room.

## HTTPS

- The dashboard, each project address and each custom domain get their own certificates
  automatically.
- **Deploy URLs need a wildcard certificate**, which needs a DNS token for the apps domain.
  Stage 1 supports Cloudflare; more DNS providers come later. Once the token is added, the
  wildcard also covers project addresses.
- Without a token, deploy URLs are off and everything else works, rollback included.
  **(call)** The alternative, one certificate per deploy URL, was rejected: Let's Encrypt
  allows about 50 new certificates a week per registered domain, so busy projects could
  block a real domain. Each certificate is also listed publicly, which would reveal the
  private URLs.
- **Custom domains:** add a domain, see the exact DNS record to create, and it goes live
  once DNS points at the server. Optional redirect between `www` and the bare domain.
- **Creating the DNS record:** if a DNS account of the team manages the domain, Podnest offers to
  create the record. It never does so without that choice, never changes or deletes a record that
  it did not make, and removes its own when the domain is deleted.

## GitHub

The dashboard creates a private GitHub App for this install in a few clicks (GitHub's
manifest flow). A private app only works on the account that owns it, so an install can
hold several: one for a personal account and one per organization. Permissions: read code
and metadata, write commit statuses. Every commit shows the deploy result and link on
GitHub.

Only people who can push to the production branch can trigger builds, and stage 1 treats
their code as trusted. Pull requests from forks never build.

## Accounts, permissions, audit

- Sign-in: email and password, optional two-factor codes. Members join by invite link, so
  no email server is needed. A command on the server resets a forgotten password. If an Owner of the
  first team chooses an email connection for it, "Forgot password" sends a link too.
- A team can require two-factor codes. The rule is a row in `settings`, and `Access` leaves the team
  out for people without codes. So it holds wherever a permission is asked, and nobody is locked out:
  everyone can still sign in and set codes up.
- Roles: Owner, Admin, Member. Roles are lists of permissions stored as data, so stage 2's
  custom roles need a screen, not a rewrite. **(foundation)**
  - Member: view, deploy, roll back, read logs.
  - Admin: also create and delete projects, and manage env vars, domains and members.
  - Owner: also instance settings and other owners.
- A project contains environments, and an environment contains services. In stage 1 a project
  has one environment, production, and every service is an app. Staging, databases and
  Compose fit in later without changing the structure. **(foundation)**
- An install starts with one team. Teams are in the data model from day one, and the screen
  for adding more comes in stage 2. A role applies to the whole team or to chosen projects;
  stage 1's screens offer the whole team only. **(foundation)**
- Every change goes through one function that checks the permission, makes the change and
  writes the audit record in the same transaction. A test fails if a route skips it.
  **(foundation)**
- This includes sign-in, password and two-factor changes.
- **Undo (foundation).** The same function saves the previous version of what it changes, encrypted
  and apart from the audit record, so secrets never appear in the log. Undo is a new change with its
  own permission check and record. It refuses, with a reason, if something newer depends on the
  change. Deleting moves an item to a bin for 7 days; its containers stop and its data is kept.
  After that, its containers, images, networks and volumes are removed. Folders of the server and
  volumes that Podnest did not name stay on the disk.
- **Plans (foundation).** A change can be prepared without being made: the function returns what
  would happen. The dashboard, CLI and MCP server use this to ask for approval first.
- Audit records store who, what, when, from where, and before/after values with secrets
  removed. The database refuses edits and deletes on them, and each record carries a
  fingerprint of the one before, so tampering shows. Someone with root on the server could
  still replace the whole file. They are kept forever by default.

## Secrets

Env vars, the GitHub key and DNS tokens are encrypted in the database (AES-256-GCM). The
key is a root-only file on the server, outside the database, so a leaked database copy is
not enough to read them. The installer tells the owner to back up that file. Values marked
"secret" can be replaced but never shown again.

An app can be connected to a database in its own environment and on its own server. Its env vars then
only say which database and which part, such as the whole address or the password. `engine` reads them
when a deploy starts, and again when a person goes back to a version or restarts it, because an old
password opens nothing. That happens only while the app is still connected, and a Compose project
cannot use more memory or processor that way than its deploy was allowed. A running version never
restarts by itself. Connecting takes the permission to change the database, because that already lets a
person choose its password. Copying the app takes it too. Previews never get such an env var, and an
app cannot leave the environment before it is disconnected.

Logs show `***` in place of the values of secret env vars and database passwords, also inside
JSON or an address. This catches mistakes, not intent: an app can always write a secret in a
form that nobody recognizes. These are not hidden: values that are very short or very common
(like `true`, `3000` or `production`), a value that the app cuts in two over several lines or
that lies across the cut of a line longer than 256 KB, and one that it encodes, shortens or
changes, for example as Base64.

## Main data

`users`, `teams`, `members` (role, optional project), `roles`, `invites`, `github_apps`,
`projects`, `environments`, `services`, `domains`, `env_vars`, `deploys`
(commit, state, image, encrypted env snapshot, URL id), `build_logs`, `jobs`,
`audit_events`, `settings`. A service points to its live
deploy. Every table for stages 1 to 5 is in [data-model.md](data-model.md).

## Done means

Checked in this workspace unless marked **server**, which needs the owner's server and
domain.

1. Next.js, Vite, plain Node, Python and Go sample apps, and one with a Dockerfile, all
   deploy with no settings changed.
2. With constant traffic during 20 deploys in a row, zero requests fail.
3. A deploy that crashes, never opens its port or returns 500s never goes live.
4. Rollback to a sleeping deploy serves traffic within 15 seconds for the sample apps.
5. Killing `web` and `engine` does not interrupt a hosted site.
6. Killing `engine` in the middle of a deploy leaves the live site up and the deploy is
   continued by itself after the restart, and deploys that were waiting run too.
7. An app container cannot reach another project, the database, `engine` or Caddy's admin.
8. A Member cannot perform an Admin action by calling the server directly.
9. Every change made in the tests has an audit record, and none contains a secret.
10. On a server limited to 1 GB, sample apps built elsewhere deploy, switch and roll back.
    On one limited to 2 GB, a build that runs out of memory fails with a clear message and
    the live site keeps serving.
11. Updating `web` and `engine` drops no requests to hosted sites, and a push made during
    the update is deployed afterwards.
12. `web`, `engine` and `caddy` together use under 150 MB after an hour idle.
13. Filling the disk to the reserve stops builds and leaves Podnest and sites working.
14. **server:** a fresh install, a GitHub push to a live HTTPS site, a build
    on GitHub, a custom domain, and a reboot after which everything comes back.
15. **server:** a forced power-off during a build, during the switch to a new deploy and during a
    backup. Each time, sites return without anyone signing in, no data is lost, and the
    interrupted job is run again or clearly reported.

## License

Apache 2.0 for the whole repository **(call)**.

## Left to the builder

UI component library, log storage format, the exact Caddy configuration, and test tools. The
folder layout and shared interfaces are in the [foundation plan](plans/foundation.md).

## Needed from the owner

- A server and a domain, by 2 January. 1 GB of RAM works, 4 GB is better. For deploy URLs, the
  domain's DNS must be on Cloudflare.
- `podnest.dev`, before launch. It looked free on 31 December and had not been bought. The install
  command and docs assume it.
