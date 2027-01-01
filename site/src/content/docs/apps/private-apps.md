---
title: Apps without a web page
description: Workers, chat bots, and apps that only your other apps may reach.
sidebar:
  order: 3
---

Not every app is a website. In the app's **Settings**, under **Who can open it**, choose one of four.
You can also choose it when you make the app.

| Choice | For | Address |
|---|---|---|
| **Everyone on the internet** | Websites and public APIs. This is the default | A public address, and your own domains |
| **Only apps in the same environment** | An internal API, a queue, a cache | `http://<app>:<port>`, shown on the app's page |
| **Nobody, it works in the background** | Workers and chat bots | None |
| **Nobody, it only has scheduled jobs** | A repository of scripts | None |

**Experimental**, from version 0.1.5-preview.4. Not tried on a real server.

## Only apps in the same environment

The app has no address on the internet and no domains. Other apps in the same environment, on the
same server, reach it by its name and port. It does not have to speak HTTP: an open port is enough.

## Nobody, it works in the background

The app opens no port and gets no `PORT` variable.

- A new version goes live when it has run for 10 seconds without a crash. One that fails later still
  goes live.
- The old version stops at once, so both run together only for a short time.
- A program that does its work and ends is not a worker. Use a [scheduled job](/docs/apps/scheduled-jobs/).
- A chat bot needs one [copy](/docs/apps/several-servers/), or it answers twice.

## Nobody, it only has scheduled jobs

From version 0.1.5-preview.11. For scripts that only run at set times. No container runs in between, so
the app uses no memory then.

- A deploy builds the new version and starts nothing. The next job uses it.
- Each [scheduled job](/docs/apps/scheduled-jobs/) gets a new container, with the env vars, volumes and
  limits of the app. It is removed when the job ends. What a job must keep belongs in a volume.
- A deploy does not cut off a job that runs.
- While you have stopped the app, its jobs do not run.
- The image needs `/bin/sh`.

## When the change counts

- Closing a public app counts when you save: its address, its domains and its open previews stop
  answering.
- Opening a private app to the internet also counts when you save.
- A background worker that you open counts from its next deploy.

## Limits

- Apps without a public address get no uptime checks.
- They run on one server only. Several copies on that server are possible.
- You can still [open a port of the server](/docs/apps/ports-and-files/) for them, for example for a
  game server.
- `podnest.toml` cannot set this, so that a push can never make a private app public.
