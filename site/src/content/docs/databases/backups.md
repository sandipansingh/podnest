---
title: Database backups
description: Make backups by hand, on a schedule, and before a deploy.
---

A backup is a full copy of a database, made while it stays in use. Podnest encrypts it before it
leaves the server, so the place that keeps it cannot read it.

Backups of an app's own [volumes](/docs/apps/volumes/) are not available yet. A database that runs inside a
Compose project is not backed up either.

First [add a place](/docs/databases/backup-stores/) where backups are kept.

## Back up now

Open the database, the **Backups** tab, and choose to back up now. A backup you made by hand is
kept until you delete it.

## On a schedule

Choose **Make a schedule** on the same tab, or **Make a plan** on the **Backups** page. A plan sets:

- **Where to keep it.**
- **How often:** every hour, day, week or month, or your own schedule in five cron fields.
- **The time zone.** The times of the plan are read in this zone.
- **How many to keep**, and **how many days** to keep them. Older ones are deleted. Leave a field
  empty for no limit.

The newest good backup is always kept, even when it is older than the plan allows. If backups have
stopped working, it is the only one left.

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

## Podnest's own data

The **Backups** page can also back up Podnest itself, with everything you set up in it. Usage numbers
and request logs are left out.

Restoring that copy on a new server is not available yet. Until it is, do not count on it to bring a
lost server back. Keep the file `secret.key` of your install safe and private: without it, no backup
can be opened.
