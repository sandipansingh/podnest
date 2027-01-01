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

In Dokploy, export a project with a passphrase of at least 12 characters. The file ends in `.dokploy` and holds one project. In Podnest choose
**Dokploy**, pick the file and enter the passphrase you chose for the export. Podnest does not save
it.

Docker Swarm stacks do not come over.

## After the import

- **Nothing is deployed yet.** Check each app, then deploy it from its own page. After version 0.1.5-preview.5,
  [**Deploy all**](/docs/apps/applications/#deploy-all) does them together.
- **Databases start empty.** Move the data yourself, and check the new passwords and addresses.
- **Domains are added, but still lead to the old server.** Each one starts to work here once you
  [point its name](/docs/domains/own-domain/) to this server.
- **Volumes and their data do not come over.**
- Scheduled backups, tags, notifications and earlier deploys do not come over.
- Without a memory limit there, an app gets 512 MB here, and a database 1024 MB.

The import lists what you have to do by hand and what it left out, with the reason. Read that list
before you switch anything off on the old server.
