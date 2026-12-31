---
title: Integrations
description: The outside services Podnest can send messages and logs to.
---

No release of Podnest is published yet. These pages describe what is in the main branch.

:::caution
**Everything that talks to an outside service is experimental.** It was tested against stand-ins,
not with real accounts.
:::

| For | Page |
|---|---|
| Messages when something goes wrong | [Notifications](/docs/integrations/notifications/) |
| Copying app logs elsewhere | [Log targets](/docs/integrations/log-targets/) |
| Numbers for your own dashboards | [Prometheus metrics](/docs/integrations/metrics/) |
| Code | [Git hosts](/docs/git/) |
| Backups | [Backup stores](/docs/databases/backup-stores/) |
| Addresses and certificates | [Domains](/docs/domains/own-domain/) |

Secret stores, such as Vault or Doppler, can be saved as a connection, but apps cannot read their
secrets yet.
