---
title: GitHub
description: Connect GitHub in a few clicks, or with an app you make yourself.
---

:::caution
**Experimental:** this was not tried with a real account yet.
:::

Your Podnest dashboard needs its own domain, so that GitHub can reach it.

## Connect in a few clicks

1. In **New app**, choose to connect GitHub.
2. Pick the team, and an organization if the repositories are not on your own account.
3. Choose **Continue on GitHub**. GitHub creates an app that belongs to you and works only for your
   Podnest.
4. Choose which repositories Podnest may read.

New pushes then deploy by themselves.

## An app you made yourself

For GitHub Enterprise Server or an existing app, open **Connections**, **New connection**, and pick
**GitHub**. Enter:

| Field | Where it is |
|---|---|
| App ID | At the top of the app's settings on GitHub |
| Private key | The `.pem` file GitHub makes under **Private keys** |
| Webhook secret | The same text as in the app's **Webhook** settings |
| Address | Only for GitHub Enterprise Server |

Give the app read access to contents and pull requests, and write access to commit statuses. Subscribe
it to push and pull request events. Set its webhook address to
`https://<your dashboard>/api/v1/hooks/github`.
