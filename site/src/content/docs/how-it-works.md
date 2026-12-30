---
title: Deploys and rollback
description: How Podnest is designed to build, switch and roll back.
---

This page describes the design. It is not built yet.

## The parts

| Part | Job |
|---|---|
| `web` | The dashboard, the API and sign-in. It faces the internet and never gets access to Docker. |
| `engine` | Builds, runs, checks and repairs. It controls Docker and is not reachable from the internet. |
| Caddy | HTTPS and routing. |
| Database | SQLite by default, or PostgreSQL. It also holds the job queue. |

## A deploy

1. You push to the production branch.
2. The build waits its turn, then runs on your server or on GitHub.
3. The new version starts next to the current one.
4. Podnest checks that it answers.
5. Traffic moves to the new version. The old one finishes its open requests.

If any step fails, the live site is meant to stay as it is, and you see the reason and the log.

## Rollback

You will pick an earlier deploy and it goes live again with the settings it was built with, without
a rebuild while its image is kept. New pushes will wait until you resume automatic deploys, so the
next push cannot bring the problem straight back.

Moving your database back is never automatic, because that would delete newer data.

## Restarts

Sites should come back first, without waiting for Podnest. Interrupted builds should run again and
waiting deploys should not be lost.

## Files your app writes

Until volumes arrive, files an app writes to its own disk are lost on the next deploy. This includes
uploads and SQLite files.
