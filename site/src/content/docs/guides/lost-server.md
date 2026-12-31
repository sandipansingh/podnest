---
title: Bring back a lost server
description: Prepare now, so that a new server can get your projects and databases back.
sidebar:
  order: 3
---

If your server is gone for good, a new one can get your people, projects, settings, apps and
databases back. It needs two things that you keep **away from the server**: a backup of Podnest
itself, and the recovery file. Without both, nothing can be opened. Prepare them today.

No release of Podnest is published yet. These steps were tried on one test machine with a WebDAV
folder, by emptying Podnest and restoring it. They were not tried on two real servers.

## Before anything happens

1. Add [a place for backups](/docs/databases/backup-stores/) that is **not on this server**: S3,
   SFTP or WebDAV. A folder on the server is lost together with it.
2. Open **Backups**. Under **If this server is lost**, choose **Back up Podnest** and make a plan
   with that place.
3. Give every database you care about [a plan](/docs/databases/backups/) too. The backup of Podnest
   does not hold their data.
4. On the server, as root, run `podnest-admin recovery-file recovery-file`. It writes the file.
5. Move that file somewhere safe, such as a password manager, and delete it from the server.

The recovery file opens every backup and every saved password. Treat it like your most important
password. Make a new one when the place for the backups of Podnest changes. The **Backups** page
says **Ready** when the backup and the file are in order.

## When the server is lost

1. Get a new server and [install Podnest](/docs/get-started/install/). Keep SQLite for Podnest's own
   data. **Do not create an account.** A Podnest that is in use refuses to be restored over.
2. Copy the recovery file to the new server.
3. As root, run `podnest-admin restore-server recovery-file` and confirm.
4. Read what it says: the time of the backup it used, and how many databases and apps come back.
5. Point your domains at the new server.
6. Sign in with your old account.

If the message says that the folder of a local backup place cannot be read, that place was on the old
server. The restore goes on without it.

Podnest then restores the databases from their newest backups, and after that deploys the apps.
You can change to PostgreSQL later with `podnest-admin use-postgres`.

## What does not come back

- **Files in the volumes of apps.** They are not in any backup.
- **Apps from a folder on your computer.** Their code is not in the backup. Run `podnest up` in the
  folder again.
- **Databases without a backup** start empty, and stopped databases are left as they are.
- **Databases inside a Compose project.** Podnest does not back them up.
- **Usage numbers and request logs.**

Apps that are built from Git are built again, so the Git host must be reachable.

## A known problem with SQLite

After a restore, an app that has the folder of a [SQLite database](/docs/databases/sqlite/) does not
start, and the server log says that the database is not there any more. The data is fine. Open the
app's volumes, take that folder away, then give the folder to the app again from the database's page.
Deploy the app once more.

## Afterwards

Open each app and check your data. Then make a new recovery file, keep it away from the server, and
delete the old copy.
