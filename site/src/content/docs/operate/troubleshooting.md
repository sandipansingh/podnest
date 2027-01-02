---
title: Troubleshooting
description: What to check when something does not work.
sidebar:
  order: 4
---

## Start here

```sh
sudo podnest-admin status
podnest doctor
```

`podnest doctor` is part of the command line tool, signed in to your dashboard with `podnest login`. With
`--fix` it repairs what Podnest can repair by itself. It never removes app data.

## Look at the logs

```sh
docker logs --tail 50 podnest-web
docker logs --tail 50 podnest-engine
docker logs --tail 50 podnest-caddy
```

## A domain does not work

Check the DNS record, that ports 80 and 443 are open, and see [your own domain](/docs/domains/own-domain/).

If the browser says "too many redirects" and the domain is at Cloudflare, set **SSL/TLS** to **Full
(strict)** there.

## The dashboard says "No access"

An Owner can let only some IP addresses open the dashboard, and yours is not one of them, or it
changed. On the server, this lets everyone open it again:

```sh
sudo podnest-admin open-dashboard
```

Then choose the addresses again, see [who can open the dashboard](/docs/operate/dashboard-access/).

## A deploy fails

Open the deploy and read its build log. Check that the app listens on `0.0.0.0` at `PORT`, and that
the health check path answers.

## An app cannot reach another service

Apps and Compose projects use IPv4 only. If the address of an outside database or API has only IPv6,
the connection fails. Use an IPv4 address of that service, or a connection pooler that has one.

## The server still has networks of deleted projects

`docker network ls` shows a network for each environment, also for those in the bin, because they can
come back. It goes when the project leaves the bin after 7 days. There is room for about 500
environments, and `podnest doctor` tells you before it runs out.

## Containers that no project knows

After `podnest-admin back`, what you made since the update is not in the dashboard, but its containers
keep running. `podnest doctor` names them. The command that `podnest-admin back` printed brings them
back. If you don't need them, `podnest doctor` also says how to remove them. Their volumes stay.

## The disk is full

Hosted sites keep running, but nothing can be saved. Podnest keeps 256 MB back and frees it when the
disk is full. Run `docker system df` to see what Docker uses, then free some space.
