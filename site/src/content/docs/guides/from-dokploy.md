---
title: Move from Dokploy
description: Bring your projects over from Dokploy.
---

On **Projects**, choose **Import**. You first see what comes over. Nothing is created until you say so,
and you can undo the whole import.

:::caution
The import is **experimental**. It was tried with Dokploy 0.32.2. Projects, apps, databases, Compose
projects and values came over, and the apps went live after **Deploy**. Private repositories were
not tried.
:::

:::caution[Known faults in the previews up to 0.1.5-preview.7]
- **You can lose the data of a PostgreSQL that uses an image of your own.** It happens when the
  image has another main version than the one chosen in Podnest, such as PostGIS 17 while the version
  says 18, or a pgvector 17 that came from Dokploy. The data is gone when Podnest replaces the
  container, for example after **Restart** or a new memory limit. Don't use such an image for now. If
  you already have such a database, don't restart or change it, and save a copy of its data outside of
  Podnest first. Databases with Podnest's own PostgreSQL images are not affected.
- A MariaDB with a row over 8 MB can't be restored from its backup, and the failed try leaves the
  database empty. Don't restore such a backup into a database that you still need.
- A good backup of a PostgreSQL can be shown as broken when the database has a second user.
:::

In Dokploy, export a project with a passphrase of at least 12 characters. The file ends in `.dokploy` and holds one project. In Podnest choose
**Dokploy**, pick the file and enter the passphrase you chose for the export. Podnest does not save
it.

Docker Swarm stacks do not come over.

## After the import

- **Nothing is deployed yet.** Check each app, then deploy it from its own page. From version 0.1.5-preview.6,
  [**Deploy all**](/docs/apps/applications/#deploy-all) does them together.
- **Databases start empty.** Move the data yourself, and check the new passwords and addresses.
- **Domains are added, but still lead to the old server.** Each one starts to work here once you
  [point its name](/docs/domains/own-domain/) to this server.
- **Volumes and their data do not come over.**
- Scheduled backups, tags, notifications and earlier deploys do not come over.
- Without a memory limit there, an app gets 512 MB here, and a database 1024 MB.

The import lists what you have to do by hand and what it left out, with the reason. Read that list
before you switch anything off on the old server.
