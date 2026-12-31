---
title: Disk space of an app
description: Count what an app and its volumes take, and hear before it is too much.
sidebar:
  order: 11
---

Open an app, choose **Usage**, and under **Disk space** choose **Measure disk space**. It is off until
you switch it on, because counting files is some work for the server's disk.

Podnest then counts what the app and its volumes take, about every 10 minutes, and less often for
very many files.

**This is not a limit.** Docker cannot hold an app to a size on the usual kind of disk. An app can
write past the size that you choose before the next count.

## Choose a size

Write a **Size in GB** and choose what happens when the app reaches it:

- **Only tell the team.** The app goes on and can use more.
- **Tell the team and stop the app.** Visitors see that it is stopped. Podnest deletes nothing. If you
  start it again, it runs for at least an hour, so that you can make room.

Your team hears at 80% of the size and again when the app reaches it. Choose where those messages go
under [notifications](/docs/integrations/notifications/).

## What is counted

- Counted: the app's volumes, and the files that each version on the server wrote outside of them.
- Not counted: images, logs, folders of the server, and volumes in the bin.

## Limits

- **Experimental**, newer than version 0.1.5-preview.3. Not tried on a second server.
- Only for apps, not for databases, Compose projects or one-click services.
- A copy of an app starts without it.
