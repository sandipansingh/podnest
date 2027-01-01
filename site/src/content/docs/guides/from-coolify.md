---
title: Move from Coolify
description: Bring your projects over from Coolify.
---

On **Projects**, choose **Import**. You first see what comes over. Nothing is created until you say so,
and you can undo the whole import.

:::caution
The import is **experimental**. It was tried with Coolify 4.7.13. Projects, apps, databases, Compose
projects and values came over, and the apps went live after **Deploy**. Private repositories were
not tried.
:::

In Coolify, switch on the API under **Settings**. Then make a token under **Keys & Tokens** as an
owner or admin, with the permission `read:sensitive`. In Podnest choose **Coolify**, and enter the
address and the token. The address must be one that Podnest can reach, so not `localhost`. Podnest uses the token once and does not save it. You can name only the
projects to bring over.

A Dockerfile that you wrote in Coolify itself comes over with its app. You find it in the settings of
the app. This works from version 0.1.5-preview.5.

Values that Coolify locks must be typed in again. One-click services come over as normal Compose
projects, and do not update from Podnest's list.

**A known fault up to version 0.1.5-preview.5:** a "Redis" database from a new Coolify is really
Valkey, and it does not start in Podnest. Fixed in 0.1.5-preview.6: update Podnest, then import again.

## Scheduled tasks

From version 0.1.5-preview.6, Coolify's scheduled tasks come over as
[scheduled jobs](/docs/apps/scheduled-jobs/), switched off, with the time zone of their old server.

- Switch a job on in Podnest only after the task is off in Coolify, or it runs twice.
- Tasks that ran without a shell, or that name no container, are listed as left out.
- The command of each job can be read in the import list and in the audit log. Do not type passwords
  into commands: use [env vars](/docs/apps/env-vars/) instead.

## After the import

- **Nothing is deployed yet.** Check each app, then deploy it from its own page. From version 0.1.5-preview.6,
  [**Deploy all**](/docs/apps/applications/#deploy-all) does them together.
- **Databases start empty.** Move the data yourself, and check the new passwords and addresses.
- **Domains are added, but still lead to the old server.** Each one starts to work here once you
  [point its name](/docs/domains/own-domain/) to this server.
- **Paths are no longer cut off.** For an address such as `shop.com/api`, Coolify takes `/api` away before the
  app sees it. Podnest passes the whole path on. The import names each such address.
- **Volumes and their data do not come over.**
- Scheduled backups, tags, notifications and earlier deploys do not come over.
- Without a memory limit there, an app gets 512 MB here, and a database 1024 MB.

The import lists what you have to do by hand and what it left out, with the reason. Read that list
before you switch anything off on the old server.
