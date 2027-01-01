---
title: Databases
description: Create a database, choose its kind and version, and manage it.
---

Podnest runs a database for your apps in its own container, with its data in a volume. There is
nothing to install on the server.

Podnest is an early preview. These pages describe what is in the main branch, which can be newer
than the preview.

:::caution[Update to the newest version first]
Three faults with databases are fixed in 0.1.5-preview.8. If your version is 0.1.5-preview.7 or older,
[update Podnest](/docs/operate/update/) before you restart, change or restore a database:
`sudo podnest-admin update`.

- **A PostgreSQL with an image of your own could lose its data.** It happened when the image has another
  main version than the one chosen in Podnest, such as PostGIS 17 while the version says 18, or a
  pgvector 17 that came from Dokploy. Podnest now refuses such a start and says which version fits. If
  you already have such a database, it goes on running after the update, but the update does not move
  its data. Make a backup of it, and restore that into a new database with the right version.
  **Don't go back to an older preview with such a database**, because its data could be lost there.
- **Known fault in 0.1.5-preview.9:** it can't restore a backup of a database with the image
  `postgis/postgis`. The restore stops and changes nothing, and the backup itself stays good. The next
  preview corrects it, so wait for that one before you move such a database.
- A MariaDB with a row over 8 MB could not be restored from its backup, and the failed try left the
  database empty. Now it comes back, or Podnest says what is missing and changes nothing.
- A good backup of a PostgreSQL could be shown as broken when the database has a second user. This is
  fixed for databases made in Podnest, not for those inside a Compose project.
:::

## Create a database

A database belongs to a project, so create a project first.

1. Open **Databases** and choose **New database**.
2. Pick the **kind**.
3. Give it a **name**. Apps reach it under this name, so its address stays the same later.
4. Pick the **project** and the **version**. Later you can [update it](/docs/databases/versions/) (from version 0.1.5-preview.5).
5. Choose **Create database**.

The first one of a kind takes longer, because the server downloads the image first.

**More choices** holds the username, database name, password, memory limit and CPU limit. Leave them
empty to get the username `app`, a database called `app` and a strong password. Podnest shows the
password it made only once, so copy it.

A database gets 1 GB of memory unless you choose another limit.

PostgreSQL can have **Extras**, also under **More choices**: pgvector for vector search, or PostGIS for
maps. Podnest picks the image that fits the version. Then run `CREATE EXTENSION vector` or
`CREATE EXTENSION postgis` once in the database. There is no PostGIS image for ARM servers.

Before you take an extra away, run `DROP EXTENSION` for it, or backups fail. Podnest shows the exact
command when you change it. An update to version 19 with PostGIS also needs one, which Podnest shows.

## What you can do with one

| Page | For |
|---|---|
| [Connect an app](/docs/databases/connect/) | The address, and the way in from your own computer |
| [Access from the internet](/docs/databases/access/) | Opening it to programs elsewhere, and changing the password |
| [Backups](/docs/databases/backups/) | Copies by hand or on a schedule |
| [Restore and checks](/docs/databases/restore/) | Bringing data back, and knowing that a backup works |
| [Where backups are kept](/docs/databases/backup-stores/) | A folder, S3, SFTP, WebDAV, Azure or Google Drive |

A database can also be stopped, started and restarted from its page.

## Change or delete it

The **Settings** tab changes the name and the limits. A new limit restarts the database. A new name
does not.

**Empty this database** gives it a fresh start: all data goes, and the address, password, version and
settings stay, so no app has to be connected again. Restart your apps afterwards, because many make
their tables only when they start. For 7 days you can bring the data back with **Go back** under
**Version**. Until then it still takes space on the server. If you emptied it more than once, **Take
back** in the history brings back the older data.

Deleting a database stops it, and apps that use it stop working. Its data stays in the bin for
7 days, and you can bring it back until then.
