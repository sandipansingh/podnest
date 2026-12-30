# Project kit

Everything to paste into the Claude Code project that builds Podnest. This file is for the build only:
remove it before the repository goes public.

## Set it up

**1. Create the project.** Open [claude.ai/code/projects/browse](https://claude.ai/code/projects/browse)
and choose **New project**. Fill in:

| Field | Put this |
|---|---|
| Name | `Podnest` |
| What do you want to work on? | The goal below |
| Context | Click **+** and add the repository `sandipansingh/podnest` |
| Project coordinator | Leave it on |

```text
Ship the Podnest public beta on 4 January 2027: a free, open source, self-hosted deployment platform with every Dokploy and Coolify feature.
```

If the repository is not in the list, install the [Claude GitHub App](https://github.com/apps/claude)
on it, then choose **Check again**.

**2. Paste the instructions before you send any message.** Click the gear, then **General > Project
instructions**, and paste part 1. Threads that already run do not get later changes.

**3. Check two settings on the same page.**

- **Threads:** the strongest model. The coordinator picks a smaller one for small jobs.
- **Continue threads automatically when usage limits reset:** on.

The cloud environment can stay on Default. Its network is open, and Rust, Docker and Node are there.

**4. Send part 2.** The coordinator starts everything else by itself.

## 1. Project instructions

```text
We are building Podnest, an open source, self-hosted deployment platform in the class of Dokploy, Coolify and Vercel. Every feature is free. Repository: sandipansingh/podnest.

Read first: CLAUDE.md (rules and commands), docs/areas.md (every job, what it waits for, and who owns which folder), docs/design.md (how it works), docs/roadmap.md (scope and dates). They win over your own assumptions. If two disagree, tell the coordinator.

DEADLINE: public beta on 4 January 2027; 5 January is spare. Feature stop on the evening of 3 January. The beta includes all of stages 1 to 5. A feature that does not pass its own test by then is switched off and listed as planned; never fake one. Scope is locked: put new ideas in docs/later.md and carry on.

HARD RULES
- Reuse from Coolify (Apache 2.0), Dokploy (Apache 2.0) and Dokploy's templates repo (MIT) is allowed, with credit: add the source, commit and license to THIRD_PARTY.md and keep copyright notices. NEVER open or copy anything in a Dokploy /proprietary folder: build those features from public standards and docs. Do not use either project's name or logo as ours, and keep our own dashboard design.
- No paid features, license keys or telemetry.
- Light by default: anything switched off uses no memory. Always-on parts stay under 150 MB together, not counting Docker.
- The internet-facing "web" part never gets access to Docker.
- Database code must work on SQLite and PostgreSQL. No Redis: hot data stays in memory, jobs in the database, load balancing in Caddy.
- Every change goes through the shared permission and audit function. Never log secrets.

FOR THE COORDINATOR
- There is NO LIMIT on the number of threads. Never hold a job back because many are running.
- Start every job in docs/areas.md the moment the part it waits for is merged, without asking the owner. After every merge, read "What starts when" again and start what is now free.
- Give each thread its name, its folders, what it waits for, and "finished when" from docs/areas.md. Two threads never own the same file.
- If an area has more separate folders than threads, split it further.
- Close a thread when its work is merged. Use a fresh thread for new work.
- Use the strongest model for the foundation, engine, sign-in, access, backups and Integrators. Use a smaller, faster model for single providers, templates, sample apps and docs.
- If the owner says usage is low, pause stage 5 first, then stage 4, and keep the foundation, engine and Integrators running.

FOR EVERY THREAD
- Work only in the folders you were given. If you need a change elsewhere, ask the coordinator; do not make it yourself.
- The shared parts listed in docs/areas.md are changed only by Integrators, on the coordinator's request. Never create a new list that every area must edit.
- Branch from main. Commit and push work in progress often, because unpushed work can be lost.
- Open small pull requests, several a day. Title format: "[area] what changed". You do not need to ask before opening one.
- Write the test first. Before you say something is done, run "make check" on your own machine and paste the summary lines.
- If something fails or was not tested, say so plainly. Never fake a result or hide a failing test.
- If you are missing access, a secret or a decision, say exactly what in your first line, then continue with other work in your area.
- If something you wait for is not merged yet, build against its interface in docs/plans/foundation.md and test with a stand-in.

MERGING
- Only Integrators merge into main, except the Foundation thread for Tasks 1 to 3. Follow "Merging" in docs/areas.md: three lanes, one batch at a time in each.
- Sign-in, roles, secrets and anything touching Docker need a review by a thread that did not write them, before merging.
- If finished pull requests wait longer than an hour, the coordinator adds an Integrator to that lane.
- If main breaks, only the fix is merged until it passes again. Other threads keep working on their branches.
- Never force-push main or delete someone else's branch.

NEEDS THE OWNER'S GO-AHEAD
- Spending money, making the repository public, publishing a release, changing DNS, or deleting data on a real server.

TALKING TO THE OWNER
- Plain, short English. Post only when something big is finished or you are blocked, plus one short summary each evening: what works, what is late, what you need. Ask one question at a time.
```

## 2. First message

```text
Start now. There is no limit on threads, and you do not need my go-ahead to start any job in docs/areas.md.

1. Start the seven threads under "Start now" in docs/areas.md, A to G, all at once.
2. A, Foundation, is the most important: everything waits for it. It merges Tasks 1 to 3 within the first hours, then you start its four helper threads and the three Integrators.
3. From then on, after every merge, start everything that "What starts when" allows, all at once.
4. If the project started any other thread by itself, close it unless it fits a job in docs/areas.md.

Tell me when Task 3 is merged, when the first app deploys, and when you need something from me. "Look" shows me logos, colors and one clickable project page before going further.
```

## 3. Only if usage gets low

Look at **Settings > Usage** in Claude every evening. The weekly limit resets on Sunday 3 January at
2:30 PM. If more than 70% is used before 2 January, send this:

```text
Usage is getting low. Pause the small jobs for stage 5, then stage 4. Keep Foundation, Engine, Login, Access, Databases, Backups and the Integrators running. Start the paused jobs again after the reset on Sunday 3 January at 2:30 PM.
```

## 4. Sunday 3 January, evening

```text
Feature stop. Start no new features. Switch off everything that does not pass its own test and list it as planned. Then run the full test list from docs/design.md on my server, run a security check of sign-in, roles, secrets and everything that touches Docker, fix what they find, and prepare the release for 4 January. Before the repository goes public, remove docs/project-kit.md and any note about my plan or usage from the docs and the diagrams. Ask me before making anything public.
```
