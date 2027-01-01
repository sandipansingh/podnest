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

A name has letters, digits, `_`, `.` and `-`, and starts with a letter or `_`. Use a dot or a dash
only if your app asks for it, as Elasticsearch does with `discovery.type`. Many shells drop such
names, so an app with its own start command, or a scheduled job, may not get them. A build may leave
them out too.

Live logs hide the values of secrets.

## In a Dockerfile

Railpack and the other ways to build see env vars by themselves. A Dockerfile has to ask for each:

```dockerfile
# Not a secret, such as an address that visitors see anyway:
ARG NEXT_PUBLIC_API_URL
# A secret, only for this one step:
RUN --mount=type=secret,id=NPM_TOKEN,env=NPM_TOKEN npm ci
RUN npm run build
```

- Write `ARG` after `FROM`, before the step that needs the value. With several stages, write it in each
  stage that needs it.
- `ARG` works only for env vars that are **not** marked as **Secret**, because the image keeps such
  values in its history. For a secret one, the build log says what to do.
- Your value goes before one that stands in the Dockerfile, such as `ARG API_URL=http://localhost`.
- Compose projects name their arguments in the Compose file, under `args`.

## Without a new build

If you only changed env vars that the build does not see, the app's page also offers **Apply without
building**. The version that is live then starts again with the new values, in seconds, and without
commits that came after it. It is a deploy of its own, so it is checked before visitors get it, and
you can go back from it. Podnest does not offer it after other changes, or for `PORT`.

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

## What the code expects

Many repositories have a file `.env.example` that names the env vars an app needs. Podnest reads it
at each deploy and shows above the list which of them are not set. **Add them** asks for the values.
It is only a hint: the app may work without some of them.

Podnest looks in the root folder of the app for `.env.example`, `.env.sample`, `.env.template` and
`.env.dist`, and takes the first. It keeps only the names, never the values in that file. Compose
projects do not have this yet.

## What Podnest gives by itself

The app gets these when it runs, and so does its build:

| Name | Value |
|---|---|
| `PODNEST_URL` | The app's address, such as `https://shop.com`. Its oldest own domain, or else its address from Podnest. An app on another server has it only with an own domain |
| `PODNEST_COMMIT` | The full ID of the commit |
| `PODNEST_BRANCH` | The branch or tag |

The running app also gets:

- `PORT`, where it must listen, unless it opens no port.
- `PODNEST_SERVER`, the name of the server it runs on. With an app on several servers, its logs and
  error reports can say where something went wrong. After you rename a server, deploy again.

- What is not known is left out. Uploaded files have no commit, and an app that visitors cannot
  open has no address.
- If you set one of these names yourself, your value is used.
- In a Dockerfile, write `ARG PODNEST_COMMIT` before the step that needs it.
- If a new commit changes no file of the app, the build uses what it kept, with the old commit and
  branch in it. The running app always gets the new ones.
- After you add a domain, deploy again so that the app sees the new address.
- Compose projects get them only where the file names them, as in `VERSION: ${PODNEST_COMMIT}`.
  The containers that do so start again with each deploy. `PODNEST_URL` is the address of the first
  page.

A value can also come from a [secret store](/docs/apps/secret-stores/), such as Vault or Infisical.

Secrets are encrypted in Podnest's database. The key is `secret.key` on your server, so
[keep a copy of it](/docs/get-started/install/#keep-the-key-safe).
