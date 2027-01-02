---
title: Deploys and rollback
description: How Podnest builds, switches and rolls back.
---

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

If any step fails, the live site stays as it is, and you see the reason and the log.

## When sites change

A new domain, a header or a login in front of an app changes Caddy's settings, and that takes a few
seconds. Caddy starts its new servers next to the old ones. Podnest then sends new visitors to the new
ones, and the old ones answer the visitors they already have. To do that, Podnest starts a small
container with full rights over the server for these few seconds. It runs one fixed script, which changes
only the network of Caddy's own container.

With HTTP/2, which browsers use, no visit was lost in our tests. With HTTP/1.1 and many visits during a
change, a few can rarely still get an empty answer, so a program should ask again then.

Some cloud machines do not allow such a container. The change works there too, but more visits with
HTTP/1.1 get an empty answer. Podnest writes that in the log of `engine`.

## Rollback

Pick an earlier deploy and it goes live again with the settings it was built with, without a new
build. New pushes wait until you resume automatic deploys, so the next push cannot bring the problem
straight back. See [Rollback](/docs/apps/rollback/).

Your database stays as it is, unless you choose to bring it back too.

## Restarts

Sites come back first, without waiting for Podnest. Interrupted builds run again and waiting deploys
are not lost.

## Files your app writes

Files an app writes to its own disk are lost on the next deploy, unless they are in a
[volume](/docs/apps/volumes/).
