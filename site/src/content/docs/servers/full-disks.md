---
title: Full disks
description: How Podnest keeps the disks of your servers free, and how many versions of an app stay.
sidebar:
  order: 4
---

Every deploy makes a new image, and images are what fills a server's disk. Podnest keeps the last
ones, so that you can go back at once, and deletes the rest.

:::note
New in version 0.1.5-preview.6. Before that, Podnest always kept 10 versions, and only warned you when
a disk was almost full.
:::

## How many versions stay

Podnest keeps the live version of each app and the last 10 before it. To change the number for all
apps, open **Settings**, then **Disk**. For one app, open it, choose **Usage**, and look under
**Earlier versions**. You can choose from 1 to 50.

With a smaller number, the versions above it are deleted after 10 minutes. Until then you can undo it.

## When a disk fills up

Podnest looks every 5 minutes. When a disk is 85% full, or has less than 2 GB free, it makes room on
that server in this order:

1. Images that failed deploys left behind.
2. The build cache. The next build of each app takes longer.
3. The oldest versions of the apps, one after the other, until the disk is 5% below the limit and has
   3 GB free.

Your team gets a message that says how much room there is now, and which versions you cannot go back
to any more. Each one is also in **History**. If you choose the events of a place for messages
yourself, this one is `disk.cleaned`.

You can change the limit, or switch this off, in **Settings**, then **Disk**. **Make room now** does the
same at once for one server.

Podnest looks at the disk that Docker keeps its images on, also if that is another one than the disk of
the server itself.

## What never goes

- Volumes, databases and backups.
- The live version of an app, also if the app is stopped or asleep.
- The version that was live before it.
- A version that you are going back to at that moment, and all versions of an app that moves to another
  server.
- Images and containers that Podnest did not make.
- For an app on several servers, all of this counts on each of them. Podnest removes an old version
  from all of its servers together, and a server that was away gives it up when it is cleaned later.
- By itself, Podnest keeps versions that it could not build again from a commit: those from a folder of
  your computer, and those from a ready-made image. With **Make room now** they can go too.

To get a deleted version back, deploy its commit again. That builds it new, so it needs the commit and
the images it starts from to still be there.

Files that an old version wrote outside of the app's own volumes go together with that version. To keep
files, give the app a [volume](/docs/apps/volumes/).

If two rounds of old versions free almost nothing, Podnest stops and keeps the others. Then the disk is
full of something else, such as data in volumes. **Settings**, then **Disk** says so, also when nothing is
left that Podnest may delete and the disk is still too full. See [disk space of an app](/docs/apps/disk-space/).
