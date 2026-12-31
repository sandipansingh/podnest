---
title: Private images
description: Run an app from an image in a registry that needs a login.
---

:::caution
**Experimental.** No registry was tried with a real account. The dashboard can save a registry, but
cannot yet choose it for an app: that step needs the [API](/docs/tools/api/).
:::

## Save the registry

Open **Connections** and add an **image registry**: Docker Hub, GitHub, GitLab, Amazon ECR, Google
Cloud, Azure, or **Other registry** for any registry with a user name and a password. Give it a token
that can only read images. Podnest does not try the login when you save it.

## Create the app

Send this to `POST /api/v1/services` with an [API key](/docs/teams/api-keys/):

```json
{
  "environment_id": "env_…",
  "kind": "app",
  "name": "private-app",
  "source": {
    "kind": "image",
    "repo": "registry.example.com/team/app:1",
    "connection_id": "con_…"
  }
}
```

Then deploy it. The image must be in the registry of the connection, so that the login never goes to
another one.

## Limits

- It works for apps that run a ready image. It does not work for Compose projects, one-click
  services or the base image of a Dockerfile.
- A wrong or missing login can show as "was not found".
- While a private image downloads, a build of another team on the same server that already knows the
  image's full digest could get it. Do not share a server with teams you do not trust.
