---
title: Move to another server
description: Move an app, a database or a Compose project to another server, with its data.
sidebar:
  order: 14
---

:::caution
**Experimental**, from version 0.1.5-preview.2. Tried with several Dockers on one machine, not with
real servers. The dashboard has it from version
0.1.5-preview.3; before that, use the API.
:::

## Move it

1. Open the app, database, Compose project or one-click service and choose **Settings**.
2. Under **Server**, choose **Move to another server**. You see this only when your team has a
   second server.
3. Choose the server and how long the old one keeps a copy, then **Continue**.
4. Read what the move means and choose **Move it**.

## Move several at once

Before a server goes, you can move everything on it from one place:

1. Open **Servers**, choose the server, and under **Runs here** choose **Move services**.
2. Tick services, or a whole project. Choose the new server, then **Continue**.
3. Read what each move means. What cannot move now is listed with the reason.
4. Choose **Move services**. They move one after the other, and the window shows how each one goes.
   You can close it: the settings of each service say it too.

Databases go first. Until both have moved, an app and its database cannot reach each other by name.
This is newer than version 0.1.5-preview.7.

## Use the API

You can also use the [API](/docs/tools/api/) with an [API key](/docs/teams/api-keys/):

```sh
curl -X POST https://deploy.example.com/api/v1/services/SERVICE-ID/move \
  -H "Authorization: Bearer $PODNEST_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"server_id": "SERVER-ID"}'
```

`GET /api/v1/servers` shows the server IDs. Add `?plan=true` to the address to read what will happen
without doing it. `GET /api/v1/services/SERVICE-ID/move` says whether it is still moving, or why it
failed.

Then **point your domains at the new server**.

## What happens

- An app without data runs on both servers for 24 hours, because some visitors still come to the old
  one. You can change that, up to a week (`old_server_hours` from 0 to 168 in the API). If the app also does work in the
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
