---
title: Azure DevOps
description: Connect Azure DevOps Services or Azure DevOps Server.
---

:::caution
**Experimental:** this was not tried with a real account yet.
:::

Open **Connections**, choose **New connection**, pick **Azure DevOps** and fill in the fields below.

| Field | What to enter |
|---|---|
| Organization address | Such as `https://dev.azure.com/acme`. For Azure DevOps Server, the collection |
| Personal access token | From User settings, with **Code (read)** and **Code (status)** |
| Hook password | Needed to deploy on a push |

## Add the webhook

The dashboard shows the webhook address when you save the connection. Later you find it under
**Connections**, **Change**.

Add service hooks of the type **Web Hooks** for code pushed and pull requests. Use `podnest` as the
basic authentication username and your hook password as the password. Send all resource details.

A pull request from a fork never gets a preview here, because Azure DevOps does not give out its code
in the original repository.
