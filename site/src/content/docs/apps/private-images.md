---
title: Private images
description: Run an app from an image in a registry that needs a login.
sidebar:
  order: 13
---

:::caution
Experimental. Not tried with a real registry account. To choose the login for an app you need the
API for now.
:::

## Save the login

Choose **Settings**, then **Connections**, then **New connection**. Under **Image registries**,
choose Docker Hub, GitHub, GitLab, Amazon ECR, Google Cloud, Azure or **Other registry**, fill in the
fields and save.

## Create the app

Send the connection with the image, using an [API key](/docs/teams/api-keys/):

```sh
curl -X POST https://deploy.example.com/api/v1/services \
  -H "Authorization: Bearer $PODNEST_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"environment_id": "ENVIRONMENT-ID", "kind": "app", "name": "shop",
       "source": {"kind": "image", "repo": "registry.example.com/shop:1",
                  "connection_id": "CONNECTION-ID"}}'
```

`GET /api/v1/environments` and `GET /api/v1/connections` show the IDs; see the
[API page](/docs/tools/api/). Then open the app and choose **Deploy**.

Podnest sends the login only to the registry of the connection. An image from another registry is
refused. A `Dockerfile` cannot yet start from a private image.
