---
title: Graphics cards
description: Give an app an NVIDIA graphics card.
sidebar:
  order: 9
---

:::caution
**Experimental.** It was never tried with a real graphics card. There is no dashboard screen: it
works through the [API](/docs/tools/api/) only.
:::

## What the server needs

An NVIDIA card, NVIDIA's driver and NVIDIA's container toolkit. Podnest does not install them. It
tells you which one is missing.

## Steps

1. Look for cards: `POST /api/v1/servers/{server}/gpus/look`. The server Podnest runs on is
   `srv_local`.
2. Read the result: `GET /api/v1/servers/{server}/gpus`. It lists the cards, or says what is missing.
3. Ask for cards for an app: `PUT /api/v1/services/{app}/gpus` with `{"count": 1}`.
4. Deploy the app.

## Limits

- Apps only, not databases or Compose projects. Previews never get a card, and neither do extra
  copies of an app on other servers.
- Apps can share a card. They then share its memory without any limit.
- Only apps of the team that owns the server can use its cards. On a server that is for everybody,
  that is the first team.
