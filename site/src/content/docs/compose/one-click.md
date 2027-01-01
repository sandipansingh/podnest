---
title: One-click services
description: Install a ready-made service, update it, and go back if an update fails.
---

Podnest comes with a list of ready-made services, such as monitoring tools and content systems. The
list is built into Podnest, and shows only services that passed a start test for the version it
offers. A passing start test means the containers start and a page answers. It does not mean every
feature was tried.

The templates are adapted from the open collections of Dokploy (MIT) and Coolify (Apache 2.0).

## Install one

1. In your project choose **One-click service**, then pick one.
2. Read **Good to know first**. Some services open ports on the server.
3. Give it a **name**, pick the project and environment, and fill in what it asks for.
4. Choose **Install**.

Podnest makes the passwords and shows them once. Save them then.

## Your own templates

Save a Compose file once, and everyone in your team can install it. This works from version
0.1.5-preview.5, and is experimental.

1. Choose **One-click service**, then **New template**.
2. Paste a Compose file, or start from a Compose project of yours whose file was pasted in.
3. Say what each `${NAME}` gets: asked at the install, a new password, the web address, or always the
   same.
4. Choose **Save template**.

- You need the right to change services in the whole team. People limited to one project cannot use
  these templates.
- A template never holds passwords or keys. Podnest refuses the ones that it recognizes by name or
  form, so look yourself too.
- No server folders, builds or fixed domains.
- Services made from it change only when somebody presses **Update**. If you delete the template, they
  keep running without updates.

## Private images

If a service needs an image that needs a login, [save the login](/docs/apps/private-images/#save-the-login)
first. Choose the registries when you install, or later under the service's **Settings**. The next
version that starts uses a new choice. This is experimental, from version 0.1.5-preview.3.

**Everyone who can update the service or change its env vars can use every image that the login can
read.**

## Update

The page of an installed service shows its version and the newest tested one. An update:

1. Downloads the new images.
2. Stops the service and copies its volumes.
3. Starts the new version and watches it for a short time.

If the new version does not work, Podnest puts the copies back and starts the version before. Env
vars you changed yourself are kept. The server needs enough free disk space for the copies.

There is no going back to an older version by hand, because an old version may not understand data
that a newer one changed.

From version 0.1.5-preview.5, the **Updates** tab can also
[tell your team](/docs/apps/image-updates/) when a newer tested version is there.

## Change it

Change environment variables on the **Env vars** tab. They are used after the next start. The
service's page also has tabs for domains, logs, scheduled jobs, site rules, files, a terminal and
backups. Stop,
start, restart and rename work from the service's page. A deleted service can be brought back for
7 days.

Installing a service does not set up backups. Make a plan on its **Backups** tab.

From version 0.1.5-preview.2, its [volumes can be backed up](/docs/apps/volumes/#back-up-the-files).
This is experimental. The service is offline while the files are copied.
