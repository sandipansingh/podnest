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

- With a Dockerfile, these three do nothing. The Dockerfile holds its own commands.
- With Railpack, the output folder is for apps with a `package.json`, or with only files.
- The commands are shown in the build log, so do not write secrets in them. They can use env vars.
- An env var such as `RAILPACK_BUILD_CMD` or `NIXPACKS_BUILD_CMD` goes before the field.

A Dockerfile with several stages is built up to its last one. To stop earlier, write the name of the
stage (after `AS`) in **Stage**.

**Finished files, without a build** answers 404 for a page without a file. For a single-page app
(such as React or Vue with a router), switch on **Single-page app**: such pages then open
`index.html`.

For a repository with several apps, set **Folder of the app**, such as `apps/web`.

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

## Limits

- A Dockerfile may only name `docker/dockerfile` in its `# syntax` line.
- Git submodules must be public, or [named in the settings](/docs/git/#private-submodules).
- Builds never reach a private network.
- A server that reaches the internet only through a web proxy cannot fetch from Git.
