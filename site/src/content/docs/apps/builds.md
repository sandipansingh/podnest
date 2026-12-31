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

For a repository with several apps, set **Folder of the app**, such as `apps/web`.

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
- Git submodules must be public.
- Builds never reach a private network.
- A server that reaches the internet only through a web proxy cannot fetch from Git.
