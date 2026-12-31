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

Podnest checks the server, and installs what it needs. Builds always run on Podnest's own server,
and the finished image is sent over.

If the server's SSH key changes, Podnest refuses to connect until you confirm the new fingerprint.

Only an owner of the first team can add a server that every team may use.

## Rent a server

With a connected cloud account, choose **Add server**, then **Order one at a cloud host**. An order is never sent twice. If it is
unclear whether it worked, check your cloud account before you try again.
