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

## Choose where something runs

With more than one server, you choose the **Server** when you make a new app, database, Compose
project or one-click service. Podnest's own server is chosen at first. A server that is offline or
not checked cannot be chosen. This choice is there from version 0.1.5-preview.3.

Apps and databases reach each other by name only on the same server. Point the domains of a website
to the server it runs on.

## Several servers behind one public address

At home or in an office, often only one server can be reached from the internet. Open the settings
of a server that cannot, and under **Visitors** choose the one that receives its visitors. This is
off at first.

- Point the domains of its apps to the server that receives the visitors. That one gets their
  certificates, and passes each visitor on over HTTPS.
- It must reach port 443 of the other server, at the address you gave when you added it.
- Passwords, blocked addresses and other rules of a website still work, on the server where it runs.
- Podnest's own server cannot be behind another one, and neither can a server that already receives
  visitors for others.
- A visitor whose address the first server cannot tell, such as one with IPv6, appears as `0.0.0.0`.
- The server that receives the visitors can see what they send, so choose one that you trust.
- An older version of Podnest does not know this choice. After going back to one, the websites are
  away until their domains lead to their own server.

Changing this can take the websites away for some minutes, until the new certificates are there. It
was tested with two web servers on one machine, not yet with two real servers.

## Rent a server

With a connected cloud account, choose **Add server**, then **Order one at a cloud host**. An order is never sent twice. If it is
unclear whether it worked, check your cloud account before you try again.
