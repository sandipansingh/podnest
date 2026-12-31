---
title: Graphics cards
description: Give an app one or more NVIDIA graphics cards.
sidebar:
  order: 12
---

:::caution
Experimental. No real graphics card was tried yet.
:::

Podnest can give apps NVIDIA cards. First install NVIDIA's driver and NVIDIA's container toolkit on
the server. Podnest does not install them, and says which one is missing.

Open the app's **Settings**. Under **Graphics cards**, enter how many the app needs and choose **Save
graphics cards**. The app gets them from its next deploy. `0` takes them away.

Only apps of the team that owns the server can use its cards. On a server for everybody, that is the
first team.

Apps can share a card, and then they share its memory without a limit. Previews of pull requests never
get a card. Compose projects cannot ask for one here.

## With the API

Use an [API key](/docs/teams/api-keys/):

```sh
curl -X PUT https://deploy.example.com/api/v1/services/APP-ID/gpus \
  -H "Authorization: Bearer $PODNEST_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"count": 1}'
```

`APP-ID` is the last part of the address of the app's page, and starts with `svc_`.
