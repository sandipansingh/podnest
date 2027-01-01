---
title: Builds
description: How Podnest turns your code into a running app.
sidebar:
  order: 2
---

Choose **How to build** in the app's settings.

| Choice | What it does |
|---|---|
| **Find out by itself** | Picks a way from what is in your repository. This is the default |
| **Dockerfile** | Builds your Dockerfile. Give its path if it is not `Dockerfile` |
| **Railpack** | Builds Node, Python, Go, PHP, Ruby and other apps without a Dockerfile |
| **Nixpacks** | Another way to build without a Dockerfile |
| **Heroku buildpacks** | Builds with Heroku's builders |
| **Paketo buildpacks** | Builds with Paketo's builders |
| **Finished files, without a build** | Serves a folder of files, such as `dist` |

Railpack and Nixpacks find the commands by themselves. To use others, fill in:

| Field | Example | What it does |
|---|---|---|
| **Install command** | `npm ci` | Replaces the command that installs what the app needs |
| **Build command** | `npm run build` | Replaces the command that builds the app |
| **Output folder** | `dist` | For a website: after the build, only this folder is served. Pages without a file of their own, such as `/about`, open `index.html` |

- With a Dockerfile, these three do nothing. The Dockerfile holds its own commands, and
  [asks for the env vars](/docs/apps/env-vars/#in-a-dockerfile) that its build needs.
- With Railpack, the output folder is for apps with a `package.json`, or with only files.
- With Nixpacks, a website that has a `404.html` in its output folder shows that page instead, with the
  status 404. Railpack always opens `index.html`.
- The commands are shown in the build log, so do not write secrets in them. They can use env vars.
- An env var such as `RAILPACK_BUILD_CMD` or `NIXPACKS_BUILD_CMD` goes before the field.

A Dockerfile with several stages is built up to its last one. To stop earlier, write the name of the
stage (after `AS`) in **Stage**.

**Finished files, without a build** answers 404 for a page without a file. For a single-page app
(such as React or Vue with a router), switch on **Single-page app**: such pages then open
`index.html`.

After a deploy, visitors see the new pages at once: for files that have a date but no `Cache-Control`
or `Expires`, Podnest tells browsers to ask each time whether they changed. To let browsers keep some
for longer, send your own `Cache-Control` from the app.

For a repository with several apps, set **Folder of the app**, such as `apps/web`. The build then gets
only this folder.

If the apps share packages, such as in a pnpm, npm, Yarn or Bun workspace, leave the folder empty and
tell Podnest what to run instead:

| Field | Example |
|---|---|
| **Build command** | `pnpm --filter web build` |
| **Start command** | `pnpm --filter web start` |

With a Dockerfile, leave the folder empty too and write its path, such as `apps/web/Dockerfile`. If
the build misses a lock file above the folder, the build log says so.

## Where to build

A server builds one app at a time, and the others wait. So a build is stopped after one hour, and it
gets half of the server's memory (at least 1 GB, at most 8 GB). To change this, open the server, choose
**Settings**, and set **Longest build** or **Memory for a build**.

Apps are built on Podnest's own server. In the app's **Settings**, under **Where to build**, you can
choose another place:

- **On GitHub:** GitHub's machines build the image and send it to Podnest. The settings show a small
  file that your repository needs.
- **On a build server:** another of [your servers](/docs/servers/add-a-server/) does the work, and the
  image goes to the server that runs the app.

### A build server

1. Add the server, open it, choose **Settings**, and tick **Builds apps**. For a server that only
   builds, take away the tick on **Runs apps, databases and other services**.
2. In the settings of the app or the Compose project, choose **On a build server**, and deploy.

- It needs the same kind of processor as the server of the app, or the deploy fails and says so.
- **Use only a server that you trust.** Its administrators can read the code, the env vars of the
  build and the logins for private base images.
- The code still passes through Podnest's own server first.
- If the build server is lost, the deploy fails and the live version stays.
- If Podnest's own server has **Builds apps** switched off, a build server builds every app and
  Compose project.

This is **experimental**, from version 0.1.5-preview.4. It was tried with two Dockers on one
machine, not with real servers in different places.

## Build without the cache

Podnest keeps what a build made, so that the next one is quicker. If a build uses something old,
open the deploy and press **Without cache**. It makes everything again, and later builds use the new
parts. In the API, send `"no_cache": true` with a new deploy. Builds on GitHub never use a cache.

## Nixpacks, Heroku and Paketo

These three are **experimental**, from version 0.1.5-preview.2. They build on your own server only,
not with **Build on GitHub**.

- Sample builds with all three also passed on ARM machines.
- The first Heroku build downloads about 0.5 GB, the first Paketo build about 1.7 GB (6 GB unpacked).
  On ARM, Paketo needs about 13 GB of free disk.
- Heroku and Paketo need lock files (such as `composer.lock`, or `requirements.txt` for Python), and
  often a `Procfile`.
- Nixpacks gets no new versions from its makers, and has no Go 1.26.
- Paketo could not build Next.js 16.

## Your app must

- listen on `0.0.0.0`, at the port in the variable `PORT`;
- answer at the health check path without a server error.

## Patch

**Patch** takes the text of a `git diff`, which changes the code before each build. Do not put
secrets in it.

## The Git folder

A build does not see the folder `.git`. If your Dockerfile runs something like `git rev-parse HEAD`,
switch on **Keep the Git folder for the build** in the app's settings.

- It holds only the commit that is deployed: no earlier commits, no branches, no tags, and no address or
  sign-in.
- It is kept only for a Dockerfile, and only if the app is not in a folder of the repository.
- `.dockerignore` must not name `.git`. If you copy all files into a folder that visitors can see, leave
  `.git` out there, or everyone can read your code.
- If you only need the ID of the commit, [use the env var](/docs/apps/env-vars/) instead.

## Limits

- A Dockerfile may only name `docker/dockerfile` in its `# syntax` line.
- Git submodules must be public, or [named in the settings](/docs/git/#private-submodules).
- Builds never reach a private network.
- Builds and apps cannot reach an address that only has IPv6.
- A server that reaches the internet only through a web proxy cannot fetch from Git.
