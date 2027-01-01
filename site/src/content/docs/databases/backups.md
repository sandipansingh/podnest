---
title: Database backups
description: Make backups by hand, on a schedule, and before a deploy.
---

A backup is a full copy of a database, made while it stays in use. Podnest encrypts it before it
leaves the server, so the place that keeps it cannot read it.

An app's files are backed up separately: see [volumes](/docs/apps/volumes/). For a database that runs
inside a Compose project, see [below](#a-database-inside-a-compose-project).

:::caution[Known faults in the previews up to 0.1.5-preview.7]
- A PostgreSQL with an image of your own can lose its data. Read the
  [warning on the databases page](/docs/databases/) before you restart or change one.
- A MariaDB with a row over 8 MB can't be restored from its backup, and the failed try leaves the
  database empty. Don't restore such a backup into a database that you still need.
- A good backup of a PostgreSQL can be shown as broken when the database has a second user.
:::

First [add a place](/docs/databases/backup-stores/) where backups are kept.

## Back up now

Open the database, the **Backups** tab, and choose to back up now. A backup you made by hand is
kept until you delete it.

## On a schedule

Choose **Make a plan** on the same tab, or on the **Backups** page. A plan sets:

- **Where to keep it.**
- **How often:** every hour, day, week or month, or your own schedule in five cron fields.
- **The time zone.** The times of the plan are read in this zone.
- **Which ones to keep.** Either the newest ones, or, after version 0.1.5-preview.6, some by day,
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
newer one passes.

A backup that was missed while Podnest was off is made once, when it is back. A stopped database is
not backed up.

If a planned backup fails, your team is told once, and again when the next one works.
Set up notifications to get that message.

## Before each new version of an app

In an app's settings, turn on **Save the database before each new version**. Podnest looks for the
database in the same environment that the app's environment variables name. If the copy fails, the
new version does not start. It needs a place for backups. If the app has a command that runs before
going live, a copy is made before it whenever there is a place for one.

This lets you [go back together with the data](/docs/databases/restore/#go-back-with-the-database).

## What you would lose

**Backups**, then **What you would lose** answers one question: if a server breaks now, what is gone?
It lists every app and database with data, the worst first:

- **Not safe:** there is no good backup on another machine, so all its data would be gone.
- **Partly safe:** only the databases inside the project have a copy elsewhere, not its files.
- **Look yourself:** it uses a folder of the server. Podnest does not back up such folders.
- **Gets old:** no plan makes new copies elsewhere, or the plan made none for over a week.
- **Not checked:** there is a copy, but it was never tried out.
- **Safe:** you would only lose what changed since the last copy.

The page only reads. It comes after version 0.1.5-preview.8. You also need
[the recovery file](/docs/operate/lost-server/) to open the backups on a new server.

## A database inside a Compose project

Open the project's **Backups** tab. Under **What of it**, choose the files of all its volumes, or only
one database. The files are copied while the project is offline. A single database is backed up while
everything runs.

This works for PostgreSQL, MySQL, MariaDB and MongoDB from their official images, also pgvector and
PostGIS. It does not work for an image that the project builds from a Dockerfile.

- A restore replaces that database only, and saves the data of now first.
- Accounts and their passwords stay as they are now. PostgreSQL gets a missing account back without a
  password. The others do not get it back.
- MySQL, MariaDB and MongoDB are empty for a moment during a restore.
- These backups cannot be downloaded.
- A plan for only the database does not back up the project's other files.
- After a [lost server](/docs/operate/lost-server/), restore them yourself once the project runs.

This is **experimental**, from version 0.1.5-preview.4.

## Podnest's own data

The **Backups** page can also back up Podnest itself, with everything you set up in it. Usage numbers
and request logs are left out.

Together with a recovery file, that copy brings a lost server back. Set it up before you need it:
[Bring back a lost server](/docs/operate/lost-server/).
