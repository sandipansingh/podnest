---
title: Server safety
description: Firewall, SSH settings, updates and image checks.
sidebar:
  order: 2
---

:::caution
Experimental. Not tried on a real cloud server. CrowdSec is not built yet.
:::

Under **Settings**, then **Server safety**, you can set a server's firewall and open ports, SSH settings, Fail2ban
and system updates. This works for Podnest's own server and for the servers you added. Choose **Look
again** first: looking changes nothing. A server that something else already looks after, such as
another firewall tool, is left alone.

A firewall or "no SSH passwords" change takes itself back after 10 minutes, unless you sign in again
and keep it. So a wrong rule does not lock you out.

## Image checks

Podnest can look for known holes in the images of your apps, and can block a new version that has
serious ones. Blocking is off until you switch it on. The list of holes needs about 2 GB of disk, and
Java libraries are not checked.

## What apps can reach

Apps of the first team can reach the internet and other machines in the server's private network.
Apps of other teams, previews and builds reach the internet only. No app can reach the server's own
programs, or the address where a cloud hands out its keys.
