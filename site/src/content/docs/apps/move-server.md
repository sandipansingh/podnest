---
title: Move to another server
description: Move an app, a database or a Compose project to another server, with its data.
sidebar:
  order: 14
---

:::caution
**Experimental**, from version 0.1.5-preview.2. Tried with several Dockers on one machine, not with
real servers.
:::

## Move it

1. Open the **Settings** of the app, database or Compose project.
2. Under **Server**, choose **Move to another server**.
3. Pick the server and how long the old one keeps a copy, then choose **Continue**.
4. Read what the move means, then choose **Move it**.

The **Server** part shows only when there is another server to move to. Then **point your domains at
the new server**.

You can also use the [API](/docs/tools/api/): `POST /api/v1/services/SERVICE-ID/move` with
`{"server_id": "SERVER-ID"}`.

## What happens

- An app without data runs on both servers for 24 hours, because some visitors still come to the old
  one. You can choose from no time to a week. If the app also does work in the
  background, both copies do it.
- With data, the service **stops while the data is copied and compared**. With a lot of data that can
  take hours. The old server keeps a copy for the same hours, then it is removed.
- Earlier versions of an app cannot be gone back to after the move.
- Services that stay behind cannot reach the moved one by its name any more. An app that uses a moved
  database from another server needs a [public port](/docs/databases/access/).

## When it cannot move

- A Compose project that uses folders of its server.
- An app with the folder of a [SQLite database](/docs/databases/sqlite/), or that database while
  other apps have its folder.
- An app that [runs on several servers](/docs/apps/several-servers/).
- While a deploy, a backup or another change of it is running.
