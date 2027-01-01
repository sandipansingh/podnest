---
title: Server terminal
description: Run commands on a server itself from the dashboard.
sidebar:
  order: 4
---

:::caution
Experimental. Not tried on a real server yet.
:::

The server terminal runs commands on the server itself, not in an app. Only an owner of the install
can use it, and it is off for each server until you switch it on.

1. Open **Servers**, choose the server, then **Terminal**.
2. Choose **Switch on** and confirm.
3. Choose **Open terminal**.

Podnest asks you to sign in again if your last sign-in is older than 10 minutes. A terminal lasts at
most 8 hours. **Switch off** takes it away again.

**On Podnest's own server, do not update Docker or Podnest here.** Both cut the terminal off in the
middle of the update. Use SSH for that.

The history shows that somebody opened a terminal, but not what they typed.

Some machines, such as some cloud machines, keep containers away from the server. The terminal on
Podnest's own server does not work there, so use SSH.

For a terminal inside an app, see [Logs and terminal](/docs/apps/logs-and-terminal/).
