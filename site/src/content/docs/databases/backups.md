---
title: Database backups
description: Make backups by hand, on a schedule, and before a deploy.
---

A backup is a full copy of a database, made while it stays in use. Podnest encrypts it before it
leaves the server, so the place that keeps it cannot read it.

An app's files are backed up separately: see [volumes](/docs/apps/volumes/). For a database that runs
inside a Compose project, see [below](#a-database-inside-a-compose-project).

:::caution[Update to the newest version first]
Three faults with databases are fixed in 0.1.5-preview.8, and two of them could cost data. If your
version is 0.1.5-preview.7 or older, [update Podnest](/docs/operate/update/) before you restart, change
or restore a database. Don't go back to an older preview
afterwards if a PostgreSQL uses an image of your own. The [databases page](/docs/databases/) has the details.

0.1.5-preview.9 can't restore a backup of a database with the image `postgis/postgis`. The restore stops and
changes nothing, and the backup itself stays good. 0.1.5-preview.10 restores it.
For a database inside a Compose project, older previews had this fault too.
:::

It holds the one database that Podnest made. If somebody makes a second database or another user in the
same server, those are not in it. The backup and its plan then name them, and your team gets a message
when a planned backup leaves out something new. Move such data into a database of its own, or copy it
yourself.

First [add a place](/docs/databases/backup-stores/) where backups are kept.

## Back up now

Open the database, the **Backups** tab, and choose to back up now. A backup you made by hand is
kept until you delete it.

## On a schedule

Choose **Make a plan** on the same tab, or on the **Backups** page. A plan sets:

- **Where to keep it.**
- **How often:** every hour, day, week or month, or your own schedule in five cron fields.
- **The time zone.** The times of the plan are read in this zone.
- **Which ones to keep.** Either the newest ones, or, from version 0.1.5-preview.7, some by day,
  week and month.

With **The newest ones** you set how many to keep, and how many days to keep them. Older ones are
deleted. Leave a field empty for no limit.

With **Some by day, week and month** you set three numbers, such as 7 days, 4 weeks and 6 months.
Podnest keeps the last backup of each of the newest 7 days, 4 weeks and 6 months, and deletes the
others. One backup can count for its day, its week and its month, so this is at most 17 backups.

- Days, weeks and months are those of the plan's time zone. A week starts on Monday.
- Only those with a good backup count. If backups stop for a month, the older ones stay.
- A backup that failed, or that failed its check, never takes the place of a good one.
- With a plan that runs every hour, only the last backup of each day stays.

If a change to a plan would delete backups, you see which ones before you save it. Undo brings the
plan back, but not the backups.

The newest good backup is always kept, even when it is older than the plan allows. If backups have
stopped working, it is the only one left. The newest one that passed its check is kept too, until a
newer one passes. Each place that a plan uses keeps its own newest, so a copy on the server never
takes the place of the one outside it. If you switch a plan off or delete it, this ends for its place.

A backup that was missed while Podnest was off is made once, when it is back. A stopped database is
not backed up. If you change the time of a plan or switch it on again, it waits for its next time.

If a planned backup fails, Podnest tries again after 10 minutes, then after 1 hour, then after
4 hours. An app or project goes offline for its backup, so there it tries only once more, and not if
the first try took over 10 minutes.

**To stop a backup** that waits or runs, choose **Stop** in its row (from version
0.1.5-preview.11). What was copied so far is removed,
and an app or project that was offline for it runs again after a few seconds. Podnest does not try a
stopped backup again, and a plan goes on at its next time. The copy from right before a restore cannot
be stopped.

Your team is told once that a plan fails, and again when this plan works. Another plan or a backup by
hand does not count.
Set up notifications to get that message.

### Hear of it when the whole server is down

If the server itself is down, Podnest cannot tell you that backups stopped. Another service can. From
version 0.1.5-preview.11:

1. Make a check at a service such as healthchecks.io, Cronitor or Uptime Kuma, and copy its address.
2. Open the plan and paste it under **Address to call after each good backup**.

Podnest then calls this address with a GET request after each good backup of this plan. If a call is
missing, the other service tells you. Podnest tries the call three times. If it does not get through,
the backup is still good. Podnest keeps the address like a password and never shows it again.

## When a backup is suddenly much smaller

A backup can work and still hold less than it should, for example because a table was emptied or an app
lost its files. So your team gets a message when the newest backup of a plan has less than half of its
usual size. The older backups still have the data, until the plan deletes them.

- It compares with the last five good backups of the same plan, and needs at least two of them. So a plan that
  keeps fewer than three backups never sends this message.
- For files of an app or project, it compares their size before they are made smaller for the backup.
- Backups under 100 KB are left out, because a few lines change them a lot.
- If you deleted the data on purpose, you don't have to do anything. After a few more backups the new
  size is the usual one.

This comes with version 0.1.5-preview.11.

## Before each new version of an app

In an app's settings, turn on **Save the database before each new version**. Podnest looks for the
database in the same environment that the app's environment variables name. If the copy fails, the
new version does not start. It needs a place for backups. If the app has a command that runs before
going live, a copy is made before it whenever there is a place for one.

This lets you [go back together with the data](/docs/databases/restore/#go-back-with-the-database).

## What you would lose

**Backups**, then **What you would lose** answers one question: if a server breaks now, what is gone?
It lists every app and database with data, the worst first:

- **Not safe:** there is no good backup outside its server, so all its data would be gone.
- **Place fails:** the place with its backups did not work at its last check.
- **Partly safe:** the backup leaves something out, and the page names it. Or only the databases inside
  a project have a backup.
- **Look yourself:** it uses a folder of the server. Podnest does not back up such folders.
- **Gets old:** no plan makes new copies, or the plan made none for over a week.
- **Not checked:** there is a copy, but it was never tried out.
- **Has a copy:** you would only lose what changed since the last one. The page names its place.

Podnest notices a place on the same server if it is a folder there, or if its address is one of your
servers or domains. It cannot notice every case, such as a name that somebody else gave to your server.
So check that the places it names stand somewhere else.

The page only reads. It comes with version 0.1.5-preview.11. You also need
[the recovery file](/docs/operate/lost-server/) to open the backups on a new server.

## A database inside a Compose project

Open the project's **Backups** tab. Under **What of it**, choose the files of all its volumes, or only
one database. The files are copied while the project is offline. A single database is backed up while
everything runs.

This works for PostgreSQL, MySQL, MariaDB and MongoDB from their official images, also for pgvector,
PostGIS, the PostgreSQL of Immich and the MariaDB of linuxserver.io. It does not work for an image that
the project builds from a Dockerfile.

- A restore replaces that database only, and saves the data of now first.
- Accounts and their passwords stay as they are now. PostgreSQL gets a missing account back without a
  password. The others do not get it back.
- MySQL, MariaDB and MongoDB are empty for a moment during a restore.
- You can load a file of `pg_dump`, `mysqldump` or `mongodump` into it with **Load a file**, from version
  0.1.5-preview.11. Podnest reads it in a separate container and makes a backup of it. Restore that backup
  to use it. If the server holds several databases, say which one. Everything in the file then belongs to
  the account that the database belongs to now.
- You can [download](/docs/databases/restore/#download-a-backup) them, from version 0.1.5-preview.11.
- A plan for only the database does not back up the project's other files.
- After a [lost server](/docs/operate/lost-server/), restore them yourself once the project runs.

This is **experimental**, from version 0.1.5-preview.4.

## Podnest's own data

The **Backups** page can also back up Podnest itself, with everything you set up in it. Usage numbers
and request logs are left out.

Together with a recovery file, that copy brings a lost server back. Set it up before you need it:
[Bring back a lost server](/docs/operate/lost-server/).
