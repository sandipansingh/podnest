---
title: Any Git address
description: Deploy from a Git server that has no page of its own here.
---

Public repositories work with just the address that starts with `https://` or `http://`. A private
one needs a [deploy key](/docs/git/deploy-keys/) or a connection. An address that starts with `ssh://`
or `git@` always needs a deploy key.

## Private repository with a password or token

Open **Connections**, choose **New connection**, pick **Any Git address**.

| Field | What to enter |
|---|---|
| Address | Such as `https://git.example.com/acme/shop.git` |
| User name and Password or token | Only for a private repository |
| Hook secret | Needed to deploy on a push. The sender signs its messages with it in the header `X-Hub-Signature-256` |

## Add the webhook

The dashboard does not show the webhook address yet. Its form is:

```
https://<your dashboard>/api/v1/hooks/git/<connection id>
```

To find the connection id, sign in to the dashboard and open
`https://<your dashboard>/api/v1/connections` in the same browser.
