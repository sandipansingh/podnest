---
title: Add another server
description: Run apps on more servers over SSH.
sidebar:
  order: 1
---

:::caution
Experimental. Setting up a clean Ubuntu or Debian server has not been tried yet.
:::

Choose **Servers**, then **Add server**. Give a name, its address, the SSH user and port. A user
other than root needs `sudo` without a password. Either let Podnest make a new key and add it to the
server, or paste a private key without a password. It is saved encrypted and never shown again.

Podnest checks the server, and installs what it needs. Apps are built on Podnest's own server, and
the finished image is sent over. A server can also [build apps](/docs/apps/builds/#a-build-server).

If the server's SSH key changes, Podnest refuses to connect until you confirm the new fingerprint.

Only an owner of the first team can add a server that every team may use.

## Change the key of Podnest

From version 0.1.5-preview.11. Do this if somebody else may have the key that Podnest signs in with, such
as one that you pasted. Your apps stay where they are, and keep running.

Open the server, then **Settings**, and choose **Change key**. Podnest makes a new key, or takes one of
yours. It puts it on the server, signs in with it once, and only then uses it. If that fails, the old
key stays in use and the server's page says why.

**As long as the old key is on the server, it still opens it.** Tick **Take the old key off the server**
if it leaked. Leave it if you or other programs sign in with it.

Podnest then tries whether the old key still opens the server. If it does, each check of the server says so
and names the key, until it is gone.

If Podnest cannot sign in any more at all, change the key too: the server's page then shows a line to add
to `.ssh/authorized_keys` there. Check the server again after that.

## Choose where something runs

With more than one server, you choose the **Server** when you make a new app, database, Compose
project or one-click service. Podnest's own server is chosen at first. A server that is offline or
not checked cannot be chosen. This choice is there from version 0.1.5-preview.3.

Apps and databases reach each other by name only on the same server. Point the domains of a website
to the server it runs on.

## Rent a server

With a connected cloud account, choose **Add server**, then **Order one at a cloud host**. An order is never sent twice. If it is
unclear whether it worked, check your cloud account before you try again.
