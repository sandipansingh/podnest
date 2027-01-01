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

:::caution[Update to the newest version first]
Three faults with databases are fixed in 0.1.5-preview.8. If your version is 0.1.5-preview.7 or older,
[update Podnest](/docs/operate/update/) before you restart, change or restore a database:
`sudo podnest-admin update`.

- **A PostgreSQL with an image of your own could lose its data.** It happened when the image has another
  main version than the one chosen in Podnest, such as PostGIS 17 while the version says 18, or a
  pgvector 17 that came from Dokploy. Podnest now refuses such a start and says which version fits. If
  you already have such a database, it goes on running after the update, but the update does not move
  its data. Make a backup of it, and restore that into a new database with the right version.
  **Don't go back to an older preview with such a database**, because its data could be lost there.
- **Known fault in 0.1.5-preview.9:** it can't restore a backup of a database with the image
  `postgis/postgis`. The restore stops and changes nothing, and the backup itself stays good. The next
  preview corrects it, so wait for that one before you move such a database.
- A MariaDB with a row over 8 MB could not be restored from its backup, and the failed try left the
  database empty. Now it comes back, or Podnest says what is missing and changes nothing.
- A good backup of a PostgreSQL could be shown as broken when the database has a second user. This is
  fixed for databases made in Podnest, not for those inside a Compose project.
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
