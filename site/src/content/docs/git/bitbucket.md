---
title: Bitbucket
description: Connect Bitbucket Cloud.
---

:::caution
**Experimental:** this was not tried with a real account yet.
:::

Open **Connections**, choose **New connection**, pick **Bitbucket** and fill in the fields below.

| Field | What to enter |
|---|---|
| Email | The email address of your Atlassian account |
| API token | A token with scopes from id.atlassian.com under Security: `read:workspace`, `read:repository`, `write:repository` and `read:pullrequest` |
| Webhook secret | Needed to deploy on a push |

## Add the webhook

The dashboard does not show the webhook address yet. Its form is:

```
https://<your dashboard>/api/v1/hooks/git/<connection id>
```

To find the connection id, sign in to the dashboard and open
`https://<your dashboard>/api/v1/connections` in the same browser.

Add it in the repository's webhooks with the same text as **Secret**. Choose pushes and pull request
created, updated, merged and declined.
