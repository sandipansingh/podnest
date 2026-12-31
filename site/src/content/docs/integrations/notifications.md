---
title: Notifications
description: Get a message by email, chat or webhook when something goes wrong.
---

:::caution
**Experimental:** none of these was tried with a real account yet.
:::

## Where messages can go

| Provider | What you need |
|---|---|
| Email | An SMTP server, the sender and one or more addresses |
| Resend | An API key, a verified sender and addresses |
| Microsoft Teams | The webhook address of a channel's workflow |
| Mattermost | A webhook address |
| Lark | A custom bot's webhook address, and its signing secret if signature checks are on |
| ntfy | A topic, and your server's address if you run your own |
| Gotify | Your server's address and an application token |
| Pushover | An API token and a user or group key |
| Webhook | Any address. Podnest sends JSON with `POST`. With a signing secret, the header `X-Podnest-Signature` holds `sha256=` and the HMAC of the body |

Addresses that lead to the server itself are refused.

## Events

| Event | When |
|---|---|
| `app.crashing` | An app keeps crashing |
| `backup.failed` | A planned backup failed |
| `disk.full`, `disk.ok` | A disk filled up, or is fine again |
| `server.lost`, `server.back` | A server stopped answering, or is back |
| `site.down`, `site.back` | A site stopped answering, or is back. Needs monitoring on |
| `tunnel.lost`, `tunnel.back` | The Cloudflare Tunnel was lost, or is back |

Use `site.*` for all events about sites, or `*` for everything.

## Add a place

The dashboard has no page for this yet. Add one with the [command line](/docs/tools/cli/), signed in
with an API key. Find your team's id with `podnest api GET /me`, and the field names of each provider
with `podnest api GET /providers`.

```sh
podnest api POST /notification-targets '{
  "team_id": "team_...",
  "provider": "webhook",
  "name": "Ops",
  "events": ["*"],
  "settings": { "url": "https://example.com/hook" }
}'
```

The answer holds the `id`. Send a test message:

```sh
podnest api POST /notification-targets/ID/test
```
