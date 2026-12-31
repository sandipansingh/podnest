---
title: Bring back a lost server
description: Set up Podnest again on a new server, from its backups.
sidebar:
  order: 4
---

:::caution
Experimental. Tried with servers played inside containers, not yet with a real lost server.
:::

If the server is gone, a new one can take over. You need two things that are not on the old server: a
backup of Podnest itself, and the **recovery file**.

## Before anything happens

1. Choose **Backups**. Under **If this server is lost**, choose **Back up Podnest**. Pick a place
   that is not on this server, such as S3-type storage, SFTP or WebDAV.
2. Make the recovery file on the server:

   ```sh
   sudo podnest-admin recovery-file recovery-file.txt
   ```

3. Move the file off the server, such as into a password manager, and delete it on the server.

**Keep the file secret.** Whoever has it can open every backup and every password saved in Podnest.
Make a new one when you change the place for the backups. The **Backups** page says when.

## On the new server

No release is published yet, so install Podnest from its code as [before](/docs/get-started/install/),
and add `--restore` to the last command:

```sh
sudo bash install/install.sh --image localhost:5000/podnest --restore recovery-file.txt
```

On a new Podnest that nobody has set up yet, you can also run
`sudo podnest-admin restore-server recovery-file.txt`.

Podnest brings back its projects, settings and people, then restores the databases and deploys the
apps by itself. Point your domains at the new server.

## What does not come back

- Files that apps wrote to volumes. They are not in any backup yet.
- A database that had no backup.
- Restoring works with SQLite only. Move to PostgreSQL afterwards, if you want it.
