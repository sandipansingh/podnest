---
title: Copies of an app
description: Run an app several times side by side, or add copies while it is busy.
sidebar:
  order: 15
---

One server can run several copies of an app. Visitors are shared between them, and one that fails is
left out. To use more than one server, see [several servers](/docs/apps/several-servers/).

## Always the same number

In the app's **Settings**, set **Copies**, from 1 to 10. It counts from the next deploy. This is
**experimental**, from version 0.1.5-preview.4.

## More while the app is busy

Set **Most copies when busy**, up to 10. **Copies** is then the lowest number. Leave it empty to keep
the same number. This works from version 0.1.5-preview.5, and is experimental. It was tried with
real load on one test machine, not on a real server.

- Podnest adds copies when they use more than 70% of their processor limit, or of one core without a
  limit, for about 30 seconds. Copies go again after some quiet minutes.
- Only the processor counts, not memory or waiting requests. An app that waits for a slow database
  does not get more.
- The highest number counts for the [team's limits](/docs/teams/limits/) all the time.
- If the server has too little free memory, the page says so.
- It works on one server only.

## Before you use copies

- Each copy may use the whole memory and processor limit, and has its own memory and files. Keep
  sign-ins in a database and uploads in S3 storage. If sign-ins are only in the app's own memory,
  visitors are signed out when they reach another copy. For a service of a Compose project, read
  [what changes with preview 13](/docs/compose/files/).
- Each copy does background work itself, and opens its own database connections. Check the database's
  limit. A chat bot needs one copy, or it answers twice.
- Not for apps with volumes, config files, server folders or ports of the server.
- A new version goes live only if all copies work. Previews always have one.
- The live log shows the first copy. From version 0.1.5-preview.5, choose another one under **Copy**.
- Each copy is a container of its own. The terminal lets you choose which one to open.
