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
| Discord | A channel's webhook address. With a role ID, errors and warnings ping that role |
| Telegram | A bot token from @BotFather and the chat ID. A topic ID for groups with topics. An address only for your own bot server, which then gets the bot token |
| Microsoft Teams | The webhook address of a channel's workflow |
| Google Chat | The webhook address of a space |
| Mattermost | A webhook address |
| Lark | A custom bot's webhook address, and its signing secret if signature checks are on |
| ntfy | A topic, and your server's address if you run your own |
| Matrix | Your homeserver's address, an access token and the ID of a room that is not encrypted |
| Gotify | Your server's address and an application token |
| Pushover | An API token and a user or group key |
| Webhook | Any address. Podnest sends JSON with `POST`. With a signing secret, the header `X-Podnest-Signature` holds `sha256=` and the HMAC of the body |

Addresses that lead to the server itself are refused.

**Google Chat** is experimental, from version 0.1.5-preview.6. On a computer, open the menu
of the space, choose **Apps & integrations**, and make a webhook there. This needs a paid Google
Workspace account that allows webhooks.

## Add a place

1. Open **Servers**, then **Where alerts go**.
2. Add a place: pick the team, how to send, a name such as "Team chat", and fill in the fields.
3. Choose what it gets: **Everything**, **Only what I choose**, or **Nothing for now**.
4. Choose **Send test** to check that a message arrives.

You can change or delete a place on the same page.

## What can be sent

With **Only what I choose**, tick what the place gets:

| Choice | Events | When |
|---|---|---|
| A site is down, or back | `site.*` | Needs [site checks](/docs/servers/monitoring/) on |
| An app keeps crashing, hangs, takes too much disk space or has a new security hole, or is fine again | `app.*` | Crashes are always watched. [Self-repair](/docs/apps/self-repair/), [disk space](/docs/apps/disk-space/) and [security holes](/docs/servers/security-holes/) need to be switched on |
| A backup failed, leaves something out or cannot be restored, or works again | `backup.*` | |
| A [scheduled job](/docs/apps/scheduled-jobs/) failed, or works again | `cron.*` | From version 0.1.5-preview.5 |
| A domain's certificate or DNS needs a look, or it must be renewed | `domain.*` | From version 0.1.5-preview.6. [Renewing](/docs/domains/registrations/) comes with 0.1.5-preview.12 and needs to be switched on |
| A deploy failed or went back, or an image has a newer version | `deploy.*` | [Newer versions](/docs/apps/image-updates/) need to be switched on |
| A server does not answer, is back, or was restarted | `server.*` | |
| A disk is almost full, has space again, or Podnest [made room](/docs/servers/full-disks/) | `disk.*` | |
| The Cloudflare Tunnel is away, or back | `tunnel.*` | |

**Also when a deploy worked** (`deploy.live`) is a tick of its own. **Everything** does not include
it. A message about a failed deploy gives no reason, because logs can hold secrets. The deploy's page
has it.

A message about a deploy names the commit, or the image. For a preview it names the pull request too.
When a deploy worked, it says the app's address if visitors can open it. This is not in a released
version yet.

From version 0.1.5-preview.6, `server.*` and `app.*` also tell you when
[memory or processor time runs out](/docs/servers/monitoring/#memory-and-processor-alerts). From
version 0.1.5-preview.5, `server.*` also tells you when Podnest had to
[start its web server again](/docs/servers/monitoring/#the-web-server). From version 0.1.5-preview.11,
`server.*` also tells the first team when an [update of Podnest](/docs/operate/update/) failed, and
when [security updates or a restart wait](/docs/servers/safety/#a-message-when-something-waits), if
you switch that on.

## Alerts for some apps only

Under **What it is for**, a place is for **The whole team**, or for **Only some apps or projects**.
This works from version 0.1.5-preview.4.

- A chosen project includes the apps that you add to it later, and previews count as their app.
  Databases and Compose projects can be chosen too.
- Such a place hears nothing about servers, disks or the tunnel. Keep one place for the whole team,
  or nobody may be told when a server is lost.
- You can choose only what you may see. If a chosen app is deleted, the place goes quiet. It does not
  change to the whole team.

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
