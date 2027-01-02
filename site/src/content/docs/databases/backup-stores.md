---
title: Where backups are kept
description: Keep backups in a folder, S3, SFTP, WebDAV, Azure or Google Drive.
---

Open **Backups**, then **Where they are kept**, then **Add a place**. A place belongs to a team.
Secret fields are never shown again.

A place outside the server keeps your backups safe when the server is lost.

Podnest does not connect when you save a place. Make one backup and look at its check to know that
it works.

:::caution
S3, SFTP, WebDAV, Azure Blob Storage and Google Drive are **experimental**. Nobody has tried them
with a real account yet.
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
| Certificate | Only if the server uses a certificate of its own: that one, or the one of the authority that signed it |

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
| Certificate | Only if the server uses a certificate of its own: that one, or the one of the authority that signed it |

In Nextcloud the address looks like
`https://cloud.example.com/remote.php/dav/files/NAME/backups`.

## Azure Blob Storage

From version 0.1.5-preview.5.

| Field | What to enter |
|---|---|
| Storage account | Its name, as the Azure portal shows it |
| Access key | One of the two under "Access keys". It opens the whole account, so use one that only holds backups |
| Container | A container that is already there |
| Folder | Optional, such as `podnest/main` |
| Address | Empty for `https://ACCOUNT.blob.core.windows.net` |

## Google Drive

From version 0.1.5-preview.5. Use one of these two ways.

**Your own Drive.** In Google Cloud, switch on the Drive API, publish your app and make a
"Web application" client. Make a refresh token for it with the scope
`https://www.googleapis.com/auth/drive.file`, for example in Google's OAuth Playground.

| Field | What to enter |
|---|---|
| Folder name | Optional. Empty means `podnest-backups`. Podnest makes it, and sees no other files |
| Client ID and Client secret | Those of your client |
| Refresh token | The token you made |

**A company's shared drive**, with a service account. A service account has no room of its own, so a
normal folder does not work.

| Field | What to enter |
|---|---|
| Service account key | The whole content of the key's JSON file |
| Folder ID | The last part of the folder's web address. The account must be able to manage it |

If the account may not delete for good there, old backups go to the drive's bin, which Google empties
after 30 days.

## A server with its own certificate

MinIO or Nextcloud at home often use a certificate that no public authority signed. Podnest then says
that it does not trust it. Show the certificate with the command below, and paste everything from
`-----BEGIN CERTIFICATE-----` to `-----END CERTIFICATE-----` into the field **Certificate**. Run the
command on the server itself, so that nobody in between can show you another one.

```sh
openssl s_client -connect localhost:9000 </dev/null | openssl x509
```

Never paste the private key. When the server gets a new certificate, enter the new one.

## Addresses in a private network

Only the first team, which owns the install, can use a place in a private network.
