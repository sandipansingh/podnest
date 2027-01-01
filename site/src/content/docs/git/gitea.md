---
title: Gitea and Forgejo
description: Connect a Gitea or Forgejo server, such as Codeberg.
---

:::caution
**Experimental:** this was not tried with a real account yet.
:::

Open **Connections**, choose **New connection**, pick **Gitea** or **Forgejo**, and fill in the fields below.

| Field | What to enter |
|---|---|
| Address | Where it runs, such as `https://codeberg.org` |
| Access token | From Settings, Applications. It needs to read your user and to read and write repositories |
| Hook secret | Needed to deploy on a push |

## Add the webhook

The dashboard shows the webhook address when you save the connection. Later you find it under
**Connections**, **Change**.

Below the address, choose **Create the webhook for me** and a repository. Podnest then adds the
webhook there, and makes a secret if the connection has none yet. Repeat it for each repository.
The owner of the token must be an administrator of the repository.

### Add it by hand

Add a webhook that sends JSON for push and pull request events, with the same text as **Secret**.
