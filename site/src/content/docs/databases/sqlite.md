---
title: SQLite
description: Give an app a SQLite database file that Podnest backs up.
---

SQLite is a file, not a server. Podnest keeps the file in a volume and gives its folder to your apps,
which open it themselves.

Podnest is an early preview. These pages describe what is in the main branch, which can be newer
than the preview.

## Create one and give it to an app

1. Open **Databases**, choose **New database** and pick **SQLite**.
2. On its page, under **Apps with this file**, choose **Give it to an app**.
3. Pick the app. The folder is `/data` unless you choose another one, so the file is `/data/app.db`.
4. Deploy or restart the app. It gets the folder then.
5. Point your app at the file, for example with an environment variable.

The app can read, change and delete everything in the database.

## Limits

- Only apps in the **same environment and on the same server** can have the file.
- An app that has it cannot move to another server.
- A database cannot be deleted while an app has its file.
- There is no password, no access from the internet and no stop button.
- An [export to Docker Compose](/docs/compose/export/) leaves SQLite out and says so.
- When you copy an environment, the copied app gets a copy of the file. An app copied alone gets
  none.

## Backups

[Backups](/docs/databases/backups/) work as for other databases, and are made while your apps keep
writing. An app that keeps the file locked for more than 5 minutes makes the backup fail.
