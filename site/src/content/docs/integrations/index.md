---
title: Integrations
description: The outside services Podnest can send messages and logs to.
---

Podnest is an early preview. These pages describe what is in the main branch, which can be newer
than the preview.

:::caution
**Almost everything that talks to an outside service is experimental.** It was tested against
stand-ins, not with real accounts. Tried for real were GitHub, Let's Encrypt,
[one certificate for all apps](/docs/domains/certificates/#one-certificate-for-all-apps) through
Cloudflare's DNS and, once, the [Cloudflare Tunnel](/docs/domains/cloudflare-tunnel/).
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

Env vars can be read from [secret stores](/docs/apps/secret-stores/): Vault or OpenBao, Doppler,
Infisical, Phase, AWS Secrets Manager and Parameter Store, Azure Key Vault and Scaleway, and from version 0.1.5-preview.6 also 1Password. The version after 0.1.5-preview.7 adds the Vault of Oracle Cloud.
