---
title: Copy, move, export and import
description: Duplicate apps and projects, or take them to another Podnest.
sidebar:
  order: 13
---

## Copy and move

In an app's settings you can **Copy this app** or **Move this app**. In a project's settings you can
**Copy this project**.

A copy gets the settings, env vars, tags, note, icon, login gate, site rules, limits, source and empty volumes.
It also keeps its [quiet times](/docs/apps/deploy-times/), looking for new commits, restarts when it
stops answering, and the disk space at which it is stopped. Scheduled jobs come switched off.

These are off in a copy: sleep, previews, looking for a new image, the request log, older logs, sending
the log to other places, and copies on other servers. Before you copy, Podnest names those that the
original has. A copy does not get domains, deploys, data or backup plans.

If you have several servers, choose under **Server** where the copy of an app runs. On another server
it cannot reach the apps and databases of the first one by their names, so it does not get the env
vars of a connected database. Podnest says so before it copies.

A move to another environment takes domains, env vars and deploys along. Nothing moves between teams.
To take something to another server, see [move to another server](/docs/apps/move-server/). One-click
services are not copied: install them again.

## Export and import

**Export this project** gives a file that another Podnest can import with **Import from Podnest**.
The file has no values of secret env vars, and no domains, limits or backup plans. An app that had a
password gets the login gate on, so it stays closed. A pasted Dockerfile is not in the file either:
paste it again in the settings of the new app.
