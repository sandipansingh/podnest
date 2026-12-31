---
title: Env vars
description: Give an app its settings and secrets.
sidebar:
  order: 4
---

Open an app, choose **Env vars**, then **Add env vars**. Write one `NAME=value` on each line, or
paste the text of a `.env` file. The next deploy uses what you change.

- **Secret:** nobody can see the value again, only replace it.
- **The build sees it too:** switch it off for a value that only the running app needs.
- **Who gets them:** one app, or a wider group so several apps share them: an environment, a project
  or a team. A closer value with the same name wins.

Live logs hide the values of secrets.

A value can also come from a [secret store](/docs/apps/secret-stores/), such as Vault or Infisical.

Secrets are encrypted in Podnest's database. The key is `secret.key` on your server, so
[keep a copy of it](/docs/get-started/install/#keep-the-key-safe).
