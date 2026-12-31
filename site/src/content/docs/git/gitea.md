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

The dashboard does not show the webhook address yet. Its form is:

```
https://<your dashboard>/api/v1/hooks/git/<connection id>
```

To find the connection id, sign in to the dashboard and open
`https://<your dashboard>/api/v1/connections` in the same browser.

Add a webhook that sends JSON for push and pull request events, with the same text as **Secret**.
