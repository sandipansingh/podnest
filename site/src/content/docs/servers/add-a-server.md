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

## A server that only another server reaches

From version 0.1.5-preview.12. Some servers have only a private address, and you sign in to them from
another one. Podnest can do the same:

1. Add the server in between first, and check it.
2. Add the server behind it with the address that it has for the one in between, such as `10.0.0.2`.
   Under **Connect through**, choose the one in between.

For a server that you already have, change it under **Settings**, then check the server again.

- Both must belong to the same team, and only one server can be in between.
- The one in between passes on the connection and cannot read it. Its SSH server must allow that:
  `AllowTcpForwarding yes` in `sshd_config`, which is the default.
- While the one in between is away, Podnest cannot reach the one behind it. Apps there keep running.
- Podnest does not remove a server while others are reached through it.
- This is only the way of Podnest itself. **Visitors do not come this way.** For a domain they must
  reach the server's own ports 80 and 443, or you use a [tunnel](/docs/domains/cloudflare-tunnel/).

## A server with only an IPv6 address

Podnest reaches other servers over IPv4 at first. For a server with only an IPv6 address, the check
fails and says so. If Podnest's own server has IPv6, run this there, then check the server again:

```sh
sudo podnest-admin ipv6 on
```

Podnest restarts for that, which cuts off a running deploy. Your sites keep running. To undo it, use
`off` instead of `on`. Apps themselves still cannot reach addresses that have only IPv6.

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

Apps and databases reach each other by name only on the same server.

A website on another server needs [a domain of its own](/docs/domains/own-domain/). Point it to the
server the website runs on. The address below your apps domain works only on Podnest's own server.
If you led that one name to the other server with a DNS record of its own, add it under **Domains**.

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
was tested with two whole servers played on one machine, not yet with two rented ones.

## Rent a server

With a connected cloud account, choose **Add server**, then **Order one at a cloud host**. An order is never sent twice. If it is
unclear whether it worked, check your cloud account before you try again.
