---
title: Connect an app to a database
description: The address of a database, and how to reach it from your own computer.
---

Only apps in the same environment of the same project can reach a database, until you
[open it to the internet](/docs/databases/access/).

## The address

Open the database and the **Connect** tab. It shows the address, host, port, username and database
name. Where the address says `PASSWORD`, put the password you saved.

## Connect a database to an app

Podnest can give an app the address and password as [env vars](/docs/apps/env-vars/), so that nobody
copies a password.

1. Open the app and choose **Env vars**, then **Connect a database**. Or open the database, choose
   **Connect**, and under **Connected apps** choose **Connect an app**.
2. Choose what the app gets, such as the whole address, and the name of each env var.
3. Choose **Connect**, then deploy the app.

- The app can read, change and delete everything in the database.
- The app and the database must be in the same environment and on the same server.
- After the password changes, the next deploy or restart uses the new one. Until then, new
  connections of the running app fail.
- Disconnecting counts from the next deploy. To lock an app out at once, change the password.
- [Previews](/docs/apps/previews/) get it only if they have their own copy of the database, and then
  it leads to the copy.
- If the database is deleted, the next deploy fails and says why.
- SQLite is [given to an app](/docs/databases/sqlite/) as a folder instead.

This is **experimental**, from version 0.1.5-preview.4. Without it, copy the address from the
**Connect** tab into an env var such as `DATABASE_URL` yourself.

## A database outside Podnest

Put its address in an env var yourself. It must have an IPv4 address: **apps and Compose projects
cannot reach an address that only has IPv6**, because their private networks use IPv4 only. Some
hosted databases give an IPv6 address by default. Use the IPv4 address or connection pooler that they
offer instead.

## From your own computer

You can use the database on your own computer through a private tunnel. It stays closed to the
internet. You need the `podnest` program, the Podnest command line tool.

Sign in once. The **Connect** tab shows the exact line for your dashboard:

```sh
podnest login https://podnest.example.com
```

### In a program such as TablePlus or DBeaver

```sh
podnest db shop-db
```

- It shows the host, port and username to enter. Podnest never shows the password again, so enter the
  one you saved.
- The port is the usual one of the database, or another if that is in use. Choose it yourself with
  `--port 5433`.
- The database is open only to programs on your computer, until you press Ctrl+C.
- It asks before it opens a production database. `--yes` skips the question.

Older versions of `podnest` do not have this command.

### While you write an app

Run this in the folder of an app that uses the database:

```sh
podnest dev
```

- It asks once for the password of the database, because Podnest never shows it again. Older versions
  of `podnest` ask for the whole address, such as `DATABASE_URL`.
- It asks before it opens a production database.
- Then it starts the app on your computer and shows the address of the database there, for as long as
  it runs.
- Without a script `dev` in `package.json`, write how the app starts: `podnest dev -- node server.js`.

Your answers are in `.podnest/dev.env` in the app's folder. After the password changes, delete its
line there and run `podnest dev` again. If you did not save the password, choose **Change password** on
the **Connect** tab.
