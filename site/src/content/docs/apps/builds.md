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
| **Finished files, without a build** | Serves a folder of files, such as `dist` |

For a repository with several apps, set **Folder of the app**, such as `apps/web`.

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
