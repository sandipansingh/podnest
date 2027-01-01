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

Podnest checks first whether the files fit, and leaves the app running if they don't. This works for a
place on the same server, and for a restore. Files with holes, such as images of virtual machines, take
their full length in a backup and after a restore.

To bring files back, restore a backup from the same tab. All files in the volumes are replaced, and
the app is offline until they are back. You can also **Restore into another service**, such as a new
app after the first one was deleted.

## Know this first

- Nothing is backed up until you make a backup or a plan.
- The old and the new version use a volume together for some seconds during a deploy.
  If your app locks its files, as Prometheus and Gitea do, switch on **Stop the old version first** in
  its settings. The app is then offline until the new version works. If that one fails, the old
  version starts again. Earlier versions then only run when you go back to them.
- If your image does not run as root, a new folder can belong to root, unless the image already has
  that folder.
- For files on a NAS or another server, see [a network disk](/docs/apps/ports-and-files/#a-network-disk-nfs-or-smb).
