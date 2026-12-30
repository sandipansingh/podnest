# Project kit

Text to paste into the Claude Code project that builds Podnest. This file is for the build only:
remove it before the repository goes public.

## Before you start

1. In Claude Code, open **Projects** and choose **New project**. Name it Podnest.
2. Add the repository `sandipansingh/podnest`. If it is not in the list, allow the Claude GitHub App to use it first.
3. Leave the **Project coordinator** switch on.
4. Paste part 1 into the project's instructions.
5. Send part 2 as the first message.

## 1. Project instructions

Paste into **Project settings > General > Project instructions**.

```text
We are building Podnest, an open source, self-hosted deployment platform in the class of Dokploy, Coolify and Vercel. Every feature is free. Repository: sandipansingh/podnest.

Read first: CLAUDE.md (rules and commands), docs/areas.md (who owns which folder), docs/design.md (how it works), docs/roadmap.md (scope and dates). They win over your own assumptions. If two disagree, tell the coordinator.

DEADLINE: public beta on 4 January 2027; 5 January is spare. Feature stop on the evening of 3 January. The beta includes all of stages 1 to 5. A feature that does not pass its own test by then is switched off and listed as planned; never fake one. Scope is locked: put new ideas in docs/later.md and carry on.

HARD RULES
- Reuse from Coolify (Apache 2.0), Dokploy (Apache 2.0) and Dokploy's templates repo (MIT) is allowed, with credit: add the source, commit and license to THIRD_PARTY.md and keep copyright notices. NEVER open or copy anything in a Dokploy /proprietary folder: build those features from public standards and docs. Do not use either project's name or logo as ours, and keep our own dashboard design.
- No paid features, license keys or telemetry.
- Light by default: anything switched off uses no memory. Always-on parts stay under 150 MB together, not counting Docker.
- The internet-facing "web" part never gets access to Docker.
- Database code must work on SQLite and PostgreSQL. No Redis: hot data stays in memory, jobs in the database, load balancing in Caddy.
- Every change goes through the shared permission and audit function. Never log secrets.

HOW THREADS WORK
- Work only in the folders your area owns. If you need a change elsewhere, ask the coordinator; do not make it yourself.
- Database structure, the API description, and permission and audit code are shared. Only the Integrator threads change them, on the coordinator's request.
- Branch from main. Commit and push work in progress often, because unpushed work can be lost.
- Open small pull requests, at least one a day. Title format: "[area] what changed".
- Write the test first. Before you say something is done, run "make check" and paste the summary lines.
- If something fails or was not tested, say so plainly. Never fake a result or hide a failing test.
- If you are missing access, a secret or a decision, say exactly what in your first line, then continue with other work in your area.

MERGING
- Integrator threads merge into main in batches: put several finished pull requests together, run the full tests once, and merge if they pass. If a batch fails, split it to find the cause. Only one batch at a time. If main breaks, fixing it comes before everything else.
- Sign-in, roles, secrets and anything touching Docker need a review by a thread that did not write them, before merging.
- Never force-push main or delete someone else's branch.

NEEDS THE OWNER'S GO-AHEAD
- Spending money, making the repository public, publishing a release, changing DNS, or deleting data on a real server.

TALKING TO THE OWNER
- Plain, short English. Say what works now, what is blocked, and what you need. Ask one question at a time.
```

## 2. First message: 31 December

```text
Start these five threads now. Folders and "finished when" are in docs/areas.md.

A. "Foundation": follow docs/plans/foundation.md task by task. Merge Tasks 1 to 3 first, within the first hours. Merge your own work into main today, because no Integrator exists yet. It is finished when Task 13 passes.
B. "Sample apps": small Next.js, Vite, Node, Python, Go, PHP and Dockerfile apps in samples/, used by every later test.
C. "Templates": agree the template format with Foundation, then write a converter for Dokploy's templates repo (MIT) and Coolify's templates (Apache 2.0) into templates/, with credit in THIRD_PARTY.md. Write an automatic check that starts each template and confirms it answers. List only those that pass. Most used first.
D. "Docs site": public docs and landing page in site/. Describe only what works; mark the rest as planned.
E. "Look": logo, colors, and one clickable mockup of the project page. Show me before going further.

B to E must not touch the server or dashboard code. Tell me when Foundation is merged, and give me docs/handover.md in short: what the areas would still have to guess.
```

## 3. Second message: once Foundation is merged

```text
Foundation is merged. Start these 14 threads now without asking me to confirm. Folders and "finished when" are in docs/areas.md. Each owns only its folders.

1. Engine: build, run, check, switch, rollback, sleep, and every case in the design's "Restarts, crashes and power cuts" table, each with its own test
2. Installer: install, update, go back a version, uninstall, disk protection
3. Dashboard A: projects, deploys, logs, domains, project map. Show me the first working screen before styling the rest.
4. Dashboard B: teams, databases, backups, servers, settings
5. Login: sign-in, passkeys, SSO, SCIM, login gate
6. Access: roles, audit log, limits, branding, API keys
7. Databases, volumes and file storage
8. Backups, automatic restore checks, and rollback that includes the database
9. Compose, environments, Dokploy import, then Coolify import
10. Git sources, GitHub builds and previews
11. Servers: SSH, several servers, creating cloud servers, Cloudflare Tunnel, monitoring
12. CLI and MCP: every item in the "Must have at launch" table for both. They use the public API only.
13. Services: continue from "Templates", then safe updates (back up, update, check, go back if broken), and export to plain Docker Compose
14. Integrator: merges in batches, runs the full tests, and makes changes to the shared parts when you ask

The roadmap's "Must have at launch" table comes before anything in stage 5.

Everything in stages 1 to 5 is meant for the beta. Order inside each area: stage 1 items first, then 2, 3, 4, 5.
Reuse these threads for follow-up work in the same area.
Post to me only when something is finished or blocked, plus one short summary each evening: what works, what is late, what you need from me.
```

## 4. Third message: scale up to 30

Send this as soon as the 14 threads have merged work and main is passing its tests.

```text
Start a second Integrator, then scale up to 30 threads for the small separate jobs in stage 5 and the long lists in stages 2 to 4: each database type, notification app, DNS provider, secret store, log destination, sign-in provider, Git host and cloud server provider, plus the SDK, Terraform and more templates.

One thread takes one small group and touches only its own files. Close each thread when its work is merged, then start the next job from the list.

Every integration needs an automatic test against a stand-in, and is labelled "experimental" until it has been tried with a real account.

Start no new threads while more than 10 pull requests are waiting to merge or main is broken. If main stays broken for over an hour, pause everything except the Integrators and the thread that broke it.
```

## 5. Fourth message: Sunday 3 January, evening

```text
Feature stop. Switch off everything that does not pass its own test and list it as planned. Then run the full test list from docs/design.md on my server, run a security check of sign-in, roles, secrets and everything that touches Docker, fix what they find, and prepare the release for 4 January. Before the repository goes public, remove docs/project-kit.md and any note about my plan or usage from the docs. Ask me before making anything public.
```
