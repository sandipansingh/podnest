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

The dashboard does not show the webhook address yet. Its form is:

```
https://<your dashboard>/api/v1/hooks/git/<connection id>
```

To find the connection id, sign in to the dashboard and open
`https://<your dashboard>/api/v1/connections` in the same browser.

In the project's webhooks, add that address with the same text as **Secret token**. Choose push
events, tag push events and merge request events.
