---
title: Versions and settings
description: Update a database to a newer version, and change the settings of its program.
sidebar:
  order: 4
---

:::caution
Both are **experimental** and come after version 0.1.5-preview.4.
:::

Open the database and its **Settings** tab. This does not apply to SQLite.

## Update to a newer version

Check first that your apps work with the new version.

1. Under **Version**, choose **Update**.
2. Pick the new version, and a [place for the backup](/docs/databases/backup-stores/).
3. Choose **Update**.

Podnest makes a backup and tries it with the new version while the database runs. Then apps lose the
database until all its data is copied, which can take long for a large one. If anything fails, the
old version goes on with all its data.

You can **Go back** for 7 days. What was saved after the update is not in the old data, but you can
return to it for 7 days.

You cannot go to an older version in any other way. If you use your own image, give one for the new
version. The official image does not have your extensions.

## Settings of the database

Some kinds of database have a field for their own settings, such as **Settings of PostgreSQL**. Write
one on each line, as `name = value`:

```
max_connections = 300
```

Saving restarts the database. If it does not know a setting or its value, it does not start until you
change that back. Do not put passwords here: everyone who can see the database sees them.
