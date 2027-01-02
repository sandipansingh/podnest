---
title: Update and go back
description: Move to a new version, and return if it makes trouble.
sidebar:
  order: 1
---

This gets the next preview:

```sh
sudo podnest-admin update
```

It only installs a higher version number. Newer code with the same number changes nothing.

Hosted sites keep running. Podnest copies its database first. If the new version does not start, the
old one comes back by itself. You can also update in the dashboard: **Settings**,
then **General**, on the **Updates** tab.

**Say when a new version is out**, on the same tab, is off at first. Once a day, Podnest then asks the
registry with its images which version is the newest, and shows it there. The places that hear about
`server.*` get one message for each version. Podnest sends nothing about your server, but the registry sees
its address, as with every download.

**Automatic updates**, on the same tab, look for a new version once a day. From version 0.1.5-preview.11,
one that did not start, or that you went back from, is left out and the next one is tried. If you go
back to a version before that, automatic updates wait until you have updated by hand once. The places under
[Notifications](/docs/integrations/notifications/) that hear about `server.*` then also get a message
when an update fails.

A newer Caddy is not installed by itself, because it pauses all sites for some seconds:

```sh
sudo podnest-admin update --with-caddy
```

It can take up to 35 seconds while long downloads are open.

Your other servers get the same Caddy a few minutes later. If it does not start on one of them, that server
keeps the old one.

## Go back

```sh
sudo podnest-admin back
```

This also puts Podnest's own database back, so deploys and settings made since the update are undone.
Files and databases of your apps are not touched. It prints the command that brings today back.

**Backups made since the update** are no longer listed after you go back, because the list is part of
Podnest's own database. Their files stay where they are. Updating again does not list them. Only the command
that `podnest-admin back` prints does, such as `podnest-admin back --to ..._undone`. So write it down.

**From 0.1.5-preview.12 to an older version:** the older version can't restore backups of files that were made
with preview 12. It refuses them and does not change them.
