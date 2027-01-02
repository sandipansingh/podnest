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

For GitHub Enterprise or an existing app, open **Connections**, **New connection**, and pick
**GitHub**. Enter:

| Field | Where it is |
|---|---|
| App ID | At the top of the app's settings on GitHub |
| Private key | The `.pem` file GitHub makes under **Private keys** |
| Webhook secret | The same text as in the app's **Webhook** settings |
| Address | Only for GitHub Enterprise Server, such as `https://github.example.com`, and for GitHub Enterprise Cloud at an address of its own, such as `https://acme.ghe.com` |

Give the app read access to contents, pull requests, checks and actions, and write access to commit statuses. Subscribe
it to push and pull request events. Set its webhook address to
`https://<your dashboard>/api/v1/hooks/github`.

## If you rename a repository

The next push brings the new name, and the app goes on deploying. Podnest must have seen a push of the
repository before the change. If it did not, or if you deploy by hand before the next push, choose the
repository again in the app's settings.

## Let Podnest see your tests

An app can wait until the tests of a push passed. Apps that Podnest makes at GitHub from now on have
the permission for it. One made earlier needs it once:

1. On GitHub, open **Settings**, **Developer settings**, **GitHub Apps**. For an organization, start
   in the settings of the organization.
2. Next to Podnest's app, choose **Edit**, then **Permissions & events**.
3. Under **Repository permissions**, set **Checks** to **Read-only**.
4. Choose **Save changes**.
5. GitHub asks the owner of each account where the app is installed to accept it. Open **Settings**,
   **Applications**, **Installed GitHub Apps**, choose **Review request** next to the app, and accept.
