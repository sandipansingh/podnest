---
title: Rollback
description: Go back to an earlier version without building it again.
sidebar:
  order: 6
---

1. Open the app and choose **Deploys**.
2. Under **History**, open the deploy you want back.
3. Choose **Go back to this deploy**, then **Go back**.

The earlier version goes live with the settings and env vars it was built with, without a new build.

![The Deploys tab with the live deploy and the older ones under History](../../../assets/docs/deploys.png)

**Automatic deploys then pause**, so the next push cannot bring the problem straight back. On the
app's **Deploys**, choose **Resume and publish the newest** or **Resume with the next push** when you
are ready.

The command before going live does not run when you go back. Your database stays as it is, unless you
tick **Bring the database back too**. Podnest offers this only if it saved the database for that
version, which you can switch on in the app's settings. Read what will be lost before you confirm.

This also works for a [SQLite database](/docs/databases/sqlite/), from version 0.1.5-preview.2
(experimental). The app must still have the folder of the database. The app is offline until the data
is back. Other apps that use the file are not stopped, so stop them first, or what they save in the
meantime can be lost.

## Deploy an older commit

To publish a commit that Podnest never built, or to build one again, open the app's **Deploys** and
choose **Deploy a commit**. Paste its full ID, as your Git host shows it. It must be on the app's
branch, or have a tag that the app follows.

Unlike going back, this is a new build with the settings and env vars of now, and automatic deploys
do not pause.

## Go back by itself

Podnest can go back without you when a new version gives visitors errors. This is experimental,
from version 0.1.5-preview.3, and off until you switch it on: in the app's **Settings**, tick **Go back by itself when visitors get
errors**. It needs the [request log](/docs/apps/visitors/).

Podnest watches each new version for its first 10 minutes. It compares server errors (status 500 and
above) with those of the version before. It acts only on a clear jump: at least 20 requests and 10
errors, at least 5% of requests, and more than three times as often as before. So an app with few
visitors stays as it is.

- It does not go back if the structure of the app's database changed, or cannot be read. Then it only
  tells your team.
- Podnest knows only a database that it runs in the same environment. With another database, leave
  this off if new versions change its structure.
- Changed data in the same structure is not noticed.
- It works for apps, not for Compose projects.
- Someone who can cause many errors in your app on purpose can also make it go back.

Automatic deploys go on afterwards, so your fix goes live as usual. The undone deploy says why.

## An address for every version

From version 0.1.5-preview.2, each version of an app can have its own address, such as
`https://shop-k3x9q2mf7a.apps.example.com`, so you can look at one before going back to it. This is
experimental. The API gives it as `url` of a deploy.

- It needs one certificate for all addresses of the apps domain. The first team gets it by
  [connecting the DNS account](/docs/domains/certificates/) that holds the domain.
- An old version sleeps until somebody visits it, then runs for 30 minutes. At most 5 are awake on a
  server, and only 1 when memory is short.
- An app with a login gate, IP rules or maintenance mode has no such addresses.

