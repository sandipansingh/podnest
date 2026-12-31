---
title: Install Podnest
description: Put Podnest on your own server, and create the first account.
sidebar:
  order: 1
---

:::caution
No release is published yet, so there is nothing to download. You can build Podnest from its code
and install that, as below. Do not use it for anything important yet.
:::

## What you need

- A server with **Ubuntu 22.04, Ubuntu 24.04 or Debian 12**, on x86-64 or ARM64. So far it was tried
  on Ubuntu 24.04 only.
- At least 1 GB of memory and 5 GB of free disk. Building from the code needs much more of both.
- Ports **80** and **443** free, and open to the internet.
- Two domain names that do not overlap, such as `deploy.example.com` for the dashboard and
  `apps.example.com` for your apps. The dashboard cannot be under the apps domain.

## Point your domains at the server

Add these two records where you manage your DNS, with your server's public address:

| Type | Name | Value |
|---|---|---|
| A | `deploy.example.com` | your server's address |
| A | `*.apps.example.com` | your server's address |

If your DNS is at Cloudflare, set both to "DNS only" for now.

## Build and install

You need Git and Docker on the server for this part. The installer downloads Podnest from an image
registry, so the commands start a small one that only this server can reach.

```sh
git clone https://github.com/sandipansingh/podnest
cd podnest
docker run -d --name registry --restart unless-stopped -p 127.0.0.1:5000:5000 registry:2
image=$(install/image/build.sh localhost:5000/podnest --load)
docker push "$image"
docker tag "$image" localhost:5000/podnest:latest
docker push localhost:5000/podnest:latest
sudo bash install/install.sh --image localhost:5000/podnest
```

The installer asks for your two domains. It checks the server, installs Docker if it is missing,
adds 2 GB of swap if the server has less than 4 GB of memory, and starts Podnest.

### Options

| Option | Meaning |
|---|---|
| `--domain NAME` | Address of the dashboard |
| `--apps-domain NAME` | Apps get addresses under it |
| `--database sqlite` or `postgres` | What Podnest keeps its own data in. SQLite is the default |
| `--server-ip IP` | The server's public address, if the installer cannot find it |
| `--tls internal` | Certificates that browsers do not trust. For tests only |
| `--yes` | Ask nothing. Needs `--domain` and `--apps-domain` |

It is safe to run the installer again: it continues where it stopped.

## Create the first account

The installer ends with a link like this:

```text
Ready: https://deploy.example.com/setup?token=...
```

The link works once. Open it and fill in your name, email and a password of at least 10 characters.
This account owns the install.

![The first screen asks for your name, email and password](../../../assets/docs/setup.png)

## Keep the key safe

Copy the file `/var/lib/podnest/data/secret.key` to a safe place outside the server. Without it,
nobody can read the secrets in a backup, not even you.

## Check that it runs

```sh
sudo podnest-admin status
```

Next: [deploy your first app](/docs/get-started/first-app/).
