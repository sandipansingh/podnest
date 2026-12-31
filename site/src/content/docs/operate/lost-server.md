---
title: Bring back a lost server
description: Set up Podnest again on a new server, from its backups.
sidebar:
  order: 4
---

:::caution
Experimental. Tried with servers played inside containers and on a test machine that was emptied,
not yet with a real lost server.
:::

If the server is gone, a new one can take over. You need two things that are not on the old server: a
backup of Podnest itself, and the **recovery file**.

## Before anything happens

1. Choose **Backups**. Under **If this server is lost**, choose **Back up Podnest**. Pick a place
   that is not on this server, such as S3-type storage, SFTP or WebDAV. Give every database you care
   about [a plan](/docs/databases/backups/) too. The backup of Podnest does not hold their data.
2. Make the recovery file on the server:

   ```sh
   sudo podnest-admin recovery-file recovery-file.txt
   ```

3. Move the file off the server, such as into a password manager, and delete it on the server.

**Keep the file secret.** Whoever has it can open every backup and every password saved in Podnest.
Make a new one when you change the place for the backups. The **Backups** page says when.

## On the new server

**Do not create an account on it.** A Podnest that is in use refuses to be restored over.

Install the early preview as [before](/docs/get-started/install/), and add `--restore`. Run this in
the folder that holds the file, or give its full path:

```sh
curl -fsSL https://podnest.dev/install.sh | sh -s -- --restore recovery-file.txt
```

On a new Podnest that nobody has set up yet, you can also run
`sudo podnest-admin restore-server recovery-file.txt`.

Podnest brings back its projects, settings and people, then restores the databases and deploys the
apps by itself. Point your domains at the new server, and sign in with your old account.

If it says that the folder of a local backup place cannot be read, that place was on the old server.
The restore goes on without it.

## What does not come back

- Files that apps wrote to volumes. They are not in any backup yet.
- A database that had no backup. It starts empty.
- Apps you sent from a folder on your computer. Run `podnest up` in the folder again.
- Databases inside a Compose project, usage numbers and request logs.
- Restoring works with SQLite only. Move to PostgreSQL afterwards, if you want it.

## A known problem with SQLite

After a restore, an app that has the folder of a [SQLite database](/docs/databases/sqlite/) does not
start, and the server log says that the database is not there any more. The data is fine. Open the
app's volumes, take that folder away, then give the folder to the app again from the database's page.
Deploy the app once more.

## Afterwards

Check your data in each app. Then make a new recovery file, keep it away from the server, and delete
the old copy.
