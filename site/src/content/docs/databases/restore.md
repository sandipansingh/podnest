---
title: Restore and check backups
description: How Podnest checks a backup, and how to bring data back.
---

## Checks

Podnest checks a finished backup by restoring it into a new, empty database of its own. That
database and its data are removed afterwards. Your real database is never touched.

| Status | Meaning |
|---|---|
| Not checked yet | It is waiting. Checks run one at a time |
| Check passed | The copy was restored and all of it could be read |
| Check failed | Do not rely on this backup. Make a new one |
| Could not be checked | The check itself did not run, for example for lack of room. It says nothing about the backup |

You can also start a check by hand. A check needs free memory and disk space on the server. Your
team is told when a backup turns out to be broken.

## Restore

1. Open the database and the **Backups** tab.
2. Choose restore on the backup you want.
3. Read the question. It names the backup, its age and what you lose.

A restore **replaces all data** with that of the backup. Podnest first saves the data of now, as a
backup that is kept for 7 days. The database must be running.

For MySQL, MariaDB and MongoDB, a full disk during a restore can leave only half of the data. Keep
enough free space.

You can only restore into the database the backup was made from. If that database was deleted for
good, its backups cannot be restored from the dashboard.

Restores wait for each other. All teams on one server share one place for them, so a long restore of one
team makes the restore of another team wait. A fair queue is planned for version 1.

## Go back with the database

When you go back to an earlier version of an app, the data stays as it is. Podnest never moves a
database back by itself, because that would delete newer data. It warns you if the database now has
another structure than when that version was live.

If **Save the database before each new version** was on, you can choose to go back **with the
database**. The app is off while its data changes. What was saved since that version is taken out
of the database, and kept as a backup for 7 days.
