---
title: Move from Coolify
description: Bring your projects over from Coolify.
---

On **Projects**, choose **Import**. You first see what comes over. Nothing is created until you say so,
and you can undo the whole import.

:::caution
The import is **experimental**. It was not tried against a real Coolify install.
:::

In Coolify, switch on the API under **Settings**. Then make a token under **Keys & Tokens** as an
owner or admin, with the permission `read:sensitive`. In Podnest choose **Coolify**, and enter the
address and the token. Podnest uses the token once and does not save it. You can name only the
projects to bring over.

A Dockerfile that you wrote in Coolify itself comes over with its app. You find it in the settings of
the app. This comes after version 0.1.5-preview.4.

Values that Coolify locks must be typed in again. One-click services come over as normal Compose
projects, and do not update from Podnest's list.

## After the import

- **Nothing is deployed yet.** Check each app, then deploy it from its own page.
- **Databases start empty.** Move the data yourself, and check the new passwords and addresses.
- **Domains are not added,** because they still lead to the old server. Add them under
  [Domains](/docs/domains/own-domain/) when you are ready to switch.
- **Volumes and their data do not come over.**
- Scheduled backups, tags, notifications and earlier deploys do not come over.
- Without a memory limit there, an app gets 512 MB here, and a database 1024 MB.

The import lists what you have to do by hand and what it left out, with the reason. Read that list
before you switch anything off on the old server.
