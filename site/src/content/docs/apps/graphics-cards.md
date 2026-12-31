---
title: Graphics cards
description: Give an app one or more NVIDIA graphics cards.
sidebar:
  order: 12
---

:::caution
Experimental. No real graphics card was tried yet. There is no button in the dashboard, only the API.
:::

Podnest can give apps NVIDIA cards. First install NVIDIA's driver and NVIDIA's container toolkit on
the server. Podnest does not install them, and says which one is missing.

Ask for cards with an [API key](/docs/teams/api-keys/):

```sh
curl -X PUT https://deploy.example.com/api/v1/services/APP-ID/gpus \
  -H "Authorization: Bearer $PODNEST_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"count": 1}'
```

`APP-ID` is the last part of the address of the app's page, and starts with `svc_`. The app gets the cards from its next deploy. `0` takes them away. Apps can share a card, and then
they share its memory without a limit. Previews of pull requests never get a card. Compose projects
cannot ask for one here.
