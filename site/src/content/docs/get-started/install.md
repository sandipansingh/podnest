---
title: Install Podnest
description: Put Podnest on your own server, and create the first account.
sidebar:
  order: 1
---

:::caution
This is an [early preview](/docs/status/#the-preview), not the beta. Much of it is experimental. Do not use it for
anything important yet.
:::

## What you need

- A fresh server with **Ubuntu 22.04, Ubuntu 24.04 or Debian 12**, on x86-64 or ARM64. So far this
  line was tried on Ubuntu 22.04 and 24.04.
- At least 1 GB of memory and 5 GB of free disk. Podnest's own parts needed about 125 MB of memory
  together after some use, measured on an Intel server and not counting Docker.
- Ports **80** and **443** free, and open to the internet, also in your provider's firewall. If they
  are closed there, your browser warns about the certificate.

## Install

Run this on your server:

```sh
curl -fsSL https://podnest.dev/install.sh | sh
```

It asks nothing, and uses `sudo` by itself if it needs it. You need no domain to try it: Podnest
starts at `https://podnest.<your server's IP, with dashes>.sslip.io`, and your apps get addresses
under `apps.<your server's IP, with dashes>.sslip.io`.

## Use your own domains

sslip.io, which gives the free address, is run by somebody else. Use your own domain before you put
anything important on your server.

You need two names that do not overlap, such as `deploy.example.com` for the dashboard and
`apps.example.com` for your apps. The dashboard cannot be under the apps domain. Add these two records
where you manage your DNS, with your server's public address:

| Type | Name | Value |
|---|---|---|
| A | `deploy.example.com` | your server's address |
| A | `*.apps.example.com` | your server's address |

If your DNS is at Cloudflare, set both to "DNS only" for now. Then install with your names:

```sh
curl -fsSL https://podnest.dev/install.sh | sh -s -- --domain deploy.example.com --apps-domain apps.example.com
```

The installer then shows the DNS records and waits for them. You can also move to your own names
later:

```sh
sudo podnest-admin change-domain --domain deploy.example.com --apps-domain apps.example.com
```

## Create the first account

The installer ends with a link like this:

```text
Ready: https://deploy.example.com/setup?token=...
```

The link works once. Open it and fill in your name, email and a password of at least 10 characters.
This account owns the install. If you like, give your first team a name. Without one, it gets yours.

![The first screen asks for your name, email and password](../../../assets/docs/setup.png)

From version 0.1.5-preview.8, `--no-dashboard` installs only the API and the command line. See
[Without the dashboard](/docs/operate/without-dashboard/).

## Keep the key safe

Copy the file `/var/lib/podnest/data/secret.key` to a safe place outside the server. Without it,
nobody can read the secrets in a backup, not even you.

## Check that it runs

```sh
sudo podnest-admin status
```

Next: [deploy your first app](/docs/get-started/first-app/).
