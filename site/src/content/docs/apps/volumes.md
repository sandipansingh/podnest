---
title: Volumes
description: Keep files between deploys, such as uploads.
sidebar:
  order: 5
---

Every deploy starts with fresh files. A **volume** is a folder that stays.

1. Open the app and choose **Volumes**, then **Add volume**.
2. Give it a name, and the whole path of the folder inside the app, such as `/app/uploads`.
3. Deploy or restart the app.

## Back up the files

From version 0.1.5-preview.2, Podnest backs up the volumes of apps, Compose projects and one-click
services. This is experimental.

1. Add [a place for backups](/docs/databases/backup-stores/). Choose one that is not on this server.
2. Open the app and choose **Backups**. Back up now, or **Make a plan**.

**The app is offline while its files are copied**, so plan it for a quiet hour. A copy that takes more
than an hour is stopped.

If the backup goes to a place elsewhere, and the server's disk clearly has room, the encrypted copy
first waits on the server. The app runs again once the copy is made, and the upload goes on without it.
This is new in version 0.1.5-preview.13. Without that room, the app is offline until all of it is sent.
The disk has clear room if it stays less than 75% full with the copy. If you set a limit below 80% for
[making room](/docs/servers/full-disks/), it must stay 5% below that limit.

Podnest checks first whether the files fit, and leaves the app running if they don't. This works for a
place on the same server, and for a restore. Files with holes, such as images of virtual machines, take
their full length in a backup and after a restore.

From version 0.1.5-preview.10, Podnest makes the files smaller in the backup. Text, programs and
databases often take a third of the room. Pictures, films and archives are small already, so they stay
as they are. Backups from before still work. An older Podnest can't read the new ones: it refuses them
and changes nothing.

To bring files back, restore a backup from the same tab. All files in the volumes are replaced, and
the app is offline until they are back. You can also **Restore into another service**, such as a new
app after the first one was deleted.

## Know this first

- Nothing is backed up until you make a backup or a plan.
- Only volumes are backed up. A folder of the server that an app or project uses is not, and Podnest
  names it before you back up. Copy it yourself.
- The old and the new version use a volume together for some seconds during a deploy.
- If your image does not run as root, a new folder can belong to root, unless the image already has
  that folder.
- For files on a NAS or another server, see [a network disk](/docs/apps/ports-and-files/#a-network-disk-nfs-or-smb).
