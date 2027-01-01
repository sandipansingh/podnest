---
title: GitLab
description: Connect GitLab.com or your own GitLab server.
---

:::caution
**Experimental:** this was not tried with a real account yet.
:::

Open **Connections**, choose **New connection**, pick **GitLab** and fill in the fields below.

| Field | What to enter |
|---|---|
| Address | Only for your own GitLab server |
| Access token | A personal, group or project access token with the scope `api` |
| Webhook secret token | Needed to deploy on a push |

## Add the webhook

The dashboard shows the webhook address when you save the connection. Later you find it under
**Connections**, **Change**.

Below the address, choose **Create the webhook for me** and a repository. Podnest then adds the
webhook there, and makes a secret if the connection has none yet. Repeat it for each repository.
The owner of the token needs the role Maintainer in the project.

### Add it by hand

In the project's webhooks, add that address with the same text as **Secret token**. Choose push
events, tag push events and merge request events.
