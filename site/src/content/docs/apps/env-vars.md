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

For a database that Podnest runs, you do not have to copy anything:
[connect it](/docs/databases/connect/#connect-a-database-to-an-app) with **Connect a database**.

## Use one value in another

Write `${{NAME}}` in a value to put in the value of another env var of the same app. It can also be
one that the app gets from its environment, project or team, from a connected database or from a
secret store:

```
DB_HOST=db.shop.com
DATABASE_URL=postgres://shop:${{DB_PASSWORD}}@${{DB_HOST}}:5432/shop
```

- The values are put in at each deploy. So after you change `DB_HOST`, deploy again.
- If one of them is a secret, live logs hide the whole value.
- A value that the build sees takes the others along, also those that only the running app should
  get.
- If a name has no env var, or some use each other in a circle, the deploy stops and says which. The
  version before goes on.
- `${NAME}` and `$NAME` are not touched. To keep `${{NAME}}` as text, write `$${{NAME}}`.
- A preview of a pull request from a fork can only use what you set for it. What it does not get
  counts as missing.

## What Podnest gives by itself

The app gets these when it runs, and so does its build:

| Name | Value |
|---|---|
| `PODNEST_URL` | The app's address, such as `https://shop.com`. Its oldest own domain, or else the address that every app has |
| `PODNEST_COMMIT` | The full ID of the commit |
| `PODNEST_BRANCH` | The branch or tag |

The running app also gets `PORT`, where it must listen, unless it opens no port.

- What is not known is left out. Uploaded files have no commit, and an app that visitors cannot
  open has no address.
- If you set one of these names yourself, your value is used.
- In a Dockerfile, write `ARG PODNEST_COMMIT` before the step that needs it.
- If a new commit changes no file of the app, the build uses what it kept, with the old commit and
  branch in it. The running app always gets the new ones.
- After you add a domain, deploy again so that the app sees the new address.
- Compose projects do not get them.

A value can also come from a [secret store](/docs/apps/secret-stores/), such as Vault or Infisical.

Secrets are encrypted in Podnest's database. The key is `secret.key` on your server, so
[keep a copy of it](/docs/get-started/install/#keep-the-key-safe).
