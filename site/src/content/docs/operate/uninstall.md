---
title: Uninstall
description: Remove Podnest, and choose what else goes with it.
sidebar:
  order: 3
---

```sh
sudo podnest-admin uninstall
```

This removes Podnest and keeps your hosted apps running and your data on disk. To remove more, add:

| Option | Also removes |
|---|---|
| `--remove-apps` | Your hosted apps |
| `--remove-app-data` | Their volumes and databases. Needs `--remove-apps` |
| `--remove-podnest-data` | Podnest's database, settings and secret key |
| `--remove-backups` | Backups kept on this server |

**What these remove cannot be brought back.** Docker stays installed.
