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
Scheduled jobs come switched off. It does not get domains, deploys, data or backup plans.

A move to another environment takes domains, env vars and deploys along. Nothing moves between teams.
To take something to another server, see [move to another server](/docs/apps/move-server/). One-click
services are not copied: install them again.

## Export and import

**Export this project** gives a file that another Podnest can import with **Import from Podnest**.
The file has no values of secret env vars, and no domains, limits or backup plans. An app that had a
password gets the login gate on, so it stays closed. A pasted Dockerfile is not in the file either:
paste it again in the settings of the new app.
