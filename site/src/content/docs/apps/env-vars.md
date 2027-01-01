---
title: Env vars
description: Give an app its settings and secrets.
sidebar:
  order: 4
---

Open an app, choose **Env vars**, then **Add env vars**. Write one `NAME=value` on each line, or
paste the text of a `.env` file. The next deploy uses what you change.

A `${NAME}` becomes the value of that name from the same text, such as in
`DATABASE_URL=postgres://${DB_USER}:${DB_PASSWORD}@db/shop`. This happens once, when you add it, so later
changes of `DB_USER` do not count. The window says what it filled in and which names it did not find.
To keep the text, use single quotes or write `\${NAME}`. A `$NAME` without braces always stays.

To update many at once, paste the whole new file again. Before you save, the window says which names are
new and which get another value. All of them are saved or none, and one **Undo** takes all back. Names
that are not in the text stay, and so do values from a database or a secret store.

- **Secret:** nobody can see the value again, only replace it.
- **The build sees it too:** switch it off for a value that only the running app needs.
- **Who gets them:** one app, or a wider group so several apps share them: an environment, a project
  or a team. A closer value with the same name wins. To share one later, choose **Change**, then
  **Share with the project**.

Live logs hide the values of secrets.

For a database that Podnest runs, you do not have to copy anything:
[connect it](/docs/databases/connect/#connect-a-database-to-an-app) with **Connect a database**.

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
