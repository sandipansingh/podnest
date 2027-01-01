---
title: Podnest's own data
description: SQLite or PostgreSQL, and what to do after damage.
sidebar:
  order: 2
---

Podnest keeps its own data in SQLite by default. You can move it to PostgreSQL, which uses more
memory. **Create the first account before you move**, or the move fails and goes back to SQLite.

```sh
sudo podnest-admin use-postgres
```

After version 0.1.5-preview.4, if the SQLite database is damaged, Podnest says so at `/health` and hosted sites keep running. It
keeps a copy every 6 hours, the last four. Put a good one back with:

```sh
sudo podnest-admin restore-database
```

Keep a copy of `/var/lib/podnest/data/secret.key` somewhere else.
