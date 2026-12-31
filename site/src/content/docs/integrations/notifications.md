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
| Slack | An incoming webhook address |
| Discord | A channel's webhook address |
| Telegram | A bot token from @BotFather and the chat ID. A topic ID for groups with topics |
| Microsoft Teams | The webhook address of a channel's workflow |
| Mattermost | A webhook address |
| Lark | A custom bot's webhook address, and its signing secret if signature checks are on |
| ntfy | A topic, and your server's address if you run your own |
| Gotify | Your server's address and an application token |
| Pushover | An API token and a user or group key |
| Webhook | Any address. Podnest sends JSON with `POST`. With a signing secret, the header `X-Podnest-Signature` holds `sha256=` and the HMAC of the body |

Addresses that lead to the server itself are refused.

## Add a place

1. Open **Servers and alerts**, then **Where alerts go**.
2. Add a place: pick the team, how to send, a name such as "Team chat", and fill in the fields.
3. Choose what it gets: **Everything**, **Only what I choose**, or **Nothing for now**.
4. Choose **Send test** to check that a message arrives.

You can change or delete a place on the same page.

## What can be sent

| Choice | Events | When |
|---|---|---|
| A site is down, or back | `site.*` | Needs monitoring on |
| A server does not answer, is back, or was restarted | `server.*` | |
| A disk is almost full, or has space again | `disk.*` | |
| The Cloudflare Tunnel is away, or back | `tunnel.*` | |

**Everything** also includes an app that keeps crashing (`app.crashing`) and a planned backup that
failed (`backup.failed`). There is no alert for a failed deploy yet.

## With the API

The same can be done from a script, with the [command line](/docs/tools/cli/) signed in with an API
key. Find your team's id with `podnest api GET /me`, and the field names of each provider with
`podnest api GET /providers`.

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
