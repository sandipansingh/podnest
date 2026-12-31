---
title: Integrations
description: The outside services Podnest can send messages and logs to.
---

Podnest is an early preview. These pages describe what is in the main branch, which can be newer
than the preview.

:::caution
**Everything that talks to an outside service is experimental.** It was tested against stand-ins,
not with real accounts.
:::

| For | Page |
|---|---|
| Messages when something goes wrong | [Notifications](/docs/integrations/notifications/) |
| Copying app logs elsewhere | [Log targets](/docs/integrations/log-targets/) |
| Questions about your server | [AI assistant](/docs/tools/assistant/) |
| Numbers for your own dashboards | [Prometheus metrics](/docs/integrations/metrics/) |
| Code | [Git hosts](/docs/git/) |
| Images that need a login | [Private images](/docs/apps/private-images/) |
| Backups | [Backup stores](/docs/databases/backup-stores/) |
| Addresses and certificates | [Domains](/docs/domains/own-domain/) |

Secret stores can be saved as a connection: Vault or OpenBao, Doppler, Infisical, Phase, AWS
Secrets Manager and Parameter Store, Azure Key Vault and Scaleway. **Apps cannot read their secrets
yet**, so there is no use for one today.
