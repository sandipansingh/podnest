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

## Download a backup

Choose **Download** in the menu of a backup. Podnest decrypts it on the way, so whoever has the file can
read all data in it. It needs the right to restore backups and to change the database.

The file is made for the database's own programs. Most are not text, so they look broken in an editor.
That is normal. Put the name of your file in place of `backup`:

| Kind | What the file is | How to read it |
|---|---|---|
| PostgreSQL | `.dump`, the custom format of `pg_dump` | `pg_restore -f backup.sql backup.dump` makes SQL text of it. `pg_restore -d my_database backup.dump` loads it |
| MySQL | `.sql.gz`, SQL text packed with gzip | `gunzip -c backup.sql.gz \| mysql my_database` |
| MariaDB | `.sql.gz`, SQL text packed with gzip | `gunzip -c backup.sql.gz \| mariadb my_database` |
| MongoDB | `.archive.gz`, an archive of `mongodump` | `mongorestore --gzip --archive=backup.archive.gz` |
| Redis, Valkey, KeyDB | `.rdb`, a snapshot | The server reads it at its start, as `dump.rdb` in its data folder. `redis-check-rdb backup.rdb` looks at it. The others have `valkey-check-rdb` and `keydb-check-rdb` |
| Dragonfly | `.rdb`, a snapshot of Dragonfly | Load it into Podnest again |
| ClickHouse | `.zip`, a backup of ClickHouse | Put it into the server's folder for backups, then `RESTORE DATABASE my_database FROM File('backup.zip')` |
| SQLite | `.db`, the whole database | `sqlite3 backup.db` |
| libSQL | `.sql`, SQL text | `sqlite3 new.db < backup.sql` |
| The files of an app or a Compose project | `.tar`, a folder for each volume | `tar -xf backup.tar` |

Use programs of the same version as the database, or newer.

From version 0.1.5-preview.10, you can also download a backup of one database inside a Compose project.
If its server holds several databases, you get a `.zip` file with one dump for each. MySQL and MariaDB
put them all into one `.sql.gz` file, which also creates them: `gunzip -c backup.sql.gz | mysql`. Accounts
and their passwords are not in the file.

A file of libSQL can hold kinds of data that only libSQL knows, such as vectors. `sqlite3` refuses
those, so load such a file into libSQL.

## Go back with the database

When you go back to an earlier version of an app, the data stays as it is. Podnest never moves a
database back by itself, because that would delete newer data. It warns you if the database now has
another structure than when that version was live.

If **Save the database before each new version** was on, you can choose to go back **with the
database**. The app is off while its data changes. What was saved since that version is taken out
of the database, and kept as a backup for 7 days.
