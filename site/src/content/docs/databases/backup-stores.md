---
title: Where backups are kept
description: Keep backups in a folder, S3 storage, SFTP or WebDAV.
---

Open **Backups**, then **Where they are kept**, then **Add a place**. A place belongs to a team.
Secret fields are never shown again.

A place outside the server keeps your backups safe when the server is lost.

Podnest does not connect when you save a place. Make one backup and look at its check to know that
it works.

:::caution
S3, SFTP and WebDAV are **experimental**. They were tested against stand-ins, not with real
accounts.
:::

## A folder on this server

The folder is `/var/lib/podnest/backups` if you leave the field empty. Podnest runs in a container,
so it cannot see other folders of the server unless you add them to it. **If the server is lost,
these backups are lost with it.** Only people who may mount server folders can add one.

## S3 and compatible storage

For Amazon S3, Cloudflare R2 and other services that speak S3.

| Field | What to enter |
|---|---|
| Address | The endpoint your provider shows, without the bucket. Empty for Amazon S3 |
| Region | Such as `eu-central-1`. For Cloudflare R2 enter `auto`. Empty means `us-east-1` |
| Bucket | A bucket that is already there |
| Folder | Optional, such as `podnest/main` |
| Access key ID and Secret access key | A key that may list, read, write and delete files in the bucket |
| Part size in MB | Optional. Empty means 32, enough for files up to 312 GB |

## SFTP

| Field | What to enter |
|---|---|
| Server and Port | The name or IP address. Empty port means 22 |
| Server fingerprint | Starts with `SHA256:`. Your provider lists it, or run the command below on the server |
| User name | The user Podnest signs in as |
| Password or Private key | One of the two. A key may have its own password |
| Folder | A folder that is already there |

```sh
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

## WebDAV

| Field | What to enter |
|---|---|
| Folder address | The WebDAV address of a folder that is already there |
| User name and Password | If the server asks. With two-factor sign-in, make an app password |

In Nextcloud the address looks like
`https://cloud.example.com/remote.php/dav/files/NAME/backups`.

## Addresses in a private network

Only the first team, which owns the install, can use a place in a private network.
