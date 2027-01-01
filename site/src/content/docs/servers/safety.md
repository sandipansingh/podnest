---
title: Server safety
description: Firewall, SSH settings, updates and image checks.
sidebar:
  order: 2
---

:::caution
Experimental. Not tried on a real cloud server.
:::

Under **Settings**, then **Server safety**, you can set a server's firewall and open ports, SSH settings, Fail2ban
and system updates. This works for Podnest's own server and for the servers you added. Choose **Look
again** first: looking changes nothing. A server that something else already looks after, such as
another firewall tool, is left alone.

A firewall or "no SSH passwords" change takes itself back after 10 minutes, unless you sign in again
and keep it. So a wrong rule does not lock you out.

## A message when something waits

From version 0.1.5-preview.11, Podnest can look at a server every day. It sends a message when security
updates have waited for 3 days, or when the server needs a restart to finish an update. A second message
says when that is over. It installs nothing and restarts nothing.

It is off at first. Open the server under **Server safety**, choose **Look again**, and then switch on
**Look every day**. It works on Ubuntu and Debian. Messages go to the
[places](/docs/integrations/notifications/) of the first team that hear about `server.*`.

On Podnest's own server, each look starts a small container with full rights over the server, only for
this one task. So it happens every day there while this is on.

## CrowdSec

From version 0.1.5-preview.2, you can switch CrowdSec on in **Server safety**. It blocks attackers
over SSH that are slow or try many names. It sends nothing out, and uses about 70 MB of memory.

It needs Debian 12 or 13, or Ubuntu 24.04. It watches SSH only. If CrowdSec was already on the server,
Podnest leaves it alone.

## Commands on the server

From version 0.1.5-preview.2, an owner of the first team can run commands on a server itself at set
times. In **Server safety**, follow the link to the server's scheduled jobs.

**These commands run as root.** Everyone who may see them can read them, so put no secrets in them.
A job inside an app is safer: see [scheduled jobs](/docs/apps/scheduled-jobs/).

## Image checks

Podnest can look for known holes in the images of your apps, and can block a new version that has
serious ones. Blocking is off until you switch it on. The list of holes needs about 2 GB of disk, and
Java libraries are not checked.

In 0.1.5-preview.4 the check can run out of memory. Update Podnest to get the fix.

## What apps can reach

Apps of the first team can reach the internet and other machines in the server's private network.
Apps of other teams, previews and builds reach the internet only. No app can reach the server's own
programs, or the address where a cloud hands out its keys.
