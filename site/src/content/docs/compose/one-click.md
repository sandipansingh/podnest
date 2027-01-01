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
4. Look at **Backups**, see below.
5. Choose **Install**.

Podnest makes the passwords and shows them once. Save them then.

## Memory

From version 0.1.5-preview.10, the page of a service says how much memory it used right after its start,
all its containers together. Podnest measured that in the start test. With data and visitors it needs
more.

If the server has less than that free, the form warns you. You can install it all the same, but the
service or other apps on the server may stop. For a server other than Podnest's own, this works only
while [monitoring](/docs/servers/monitoring/) is on.

## Backups from the start

From version 0.1.5-preview.7, an install also makes a daily
[backup plan](/docs/databases/backups/) for a service that keeps data. This is experimental.

- It needs a place that keeps the backups. If your team has none yet, the form says that the service
  gets no backups, and links to where you add one.
- The newest 7 backups stay. Change or delete the plan at any time on the service's **Backups** tab.
- The service is offline while its files are copied, so choose an hour with few visitors.
- Untick **Back it up every day** to install it without backups.
- Your role needs the rights to plan backups and to restart the service. Without them it gets none.
- An install over the API or by an AI gets backups only if the request names a place. The plan that it
  shows first warns if there are none.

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

If a service stops because it needs more memory, raise **Memory in MB for each container** on its
**Settings** tab (from version 0.1.5-preview.7), then update the service or try the install again.
Each container gets at most 1024 MB, unless its template says otherwise. Large services such as GitLab
get more. Your own number wins over a lower one of the template, also after an update.

A new version can come with more memory than the one you have. Podnest shows the old and the new amount
before the update starts. If your team or project has a [memory limit](/docs/teams/limits/) and the new
version does not fit in it, the update is refused and the old version keeps running. Raise the limit
first.

Up to 0.1.5-preview.6, an install sets up no backups. Make a plan on its **Backups** tab.

From version 0.1.5-preview.2, its [volumes can be backed up](/docs/apps/volumes/#back-up-the-files).
This is experimental. The service is offline while the files are copied.
