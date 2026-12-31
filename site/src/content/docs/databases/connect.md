---
title: Connect an app to a database
description: The address of a database, and how to reach it from your own computer.
---

Only apps in the same environment of the same project can reach a database, until you
[open it to the internet](/docs/databases/access/).

## The address

Open the database and the **Connect** tab. It shows the address, host, port, username and database
name. Where the address says `PASSWORD`, put the password you saved.

Give the address to your app as an [environment variable](/docs/apps/env-vars/), for example `DATABASE_URL`.

## From your own computer

While you write an app, you can use the database through a private tunnel. The database stays
closed to the internet. You need the `podnest` program, the Podnest command line tool.

Sign in once. The **Connect** tab shows the exact line for your dashboard:

```sh
podnest login https://podnest.example.com
```

Then run this in the folder of an app that uses the database:

```sh
podnest dev
```

It starts the app on your computer and shows the address of the database there, for as long as it
runs.
