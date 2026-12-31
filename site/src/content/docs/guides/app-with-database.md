---
title: An app with a database, with backups
description: Go from a Git repository to a live address, with PostgreSQL and daily backups.
sidebar:
  order: 1
---

This guide puts a small guestbook online. It counts visits in PostgreSQL. You need a Podnest server
and a Git repository.

No release of Podnest is published yet. See [install](/docs/get-started/install/).

## 1. Write the app

In a new folder:

```sh
npm init -y
npm install pg
```

`server.js`:

```js
const http = require('node:http');
const { Client } = require('pg');

async function visits() {
  const db = new Client({ connectionString: process.env.DATABASE_URL });
  await db.connect();
  await db.query('CREATE TABLE IF NOT EXISTS visits (at timestamptz DEFAULT now())');
  await db.query('INSERT INTO visits DEFAULT VALUES');
  const { rows } = await db.query('SELECT count(*) FROM visits');
  await db.end();
  return rows[0].count;
}

http
  .createServer(async (request, response) => {
    if (request.url === '/health') return response.end('ok');
    // A browser also asks for an icon. That is not a visit.
    if (request.url !== '/') return response.writeHead(404).end();
    try {
      response.end(`Visit number ${await visits()}\n`);
    } catch (error) {
      console.error(error.message);
      response.writeHead(500).end('The database did not answer.\n');
    }
  })
  .listen(process.env.PORT || 8080, '0.0.0.0');
```

`Dockerfile`:

```dockerfile
FROM node:22-alpine
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci --omit=dev
COPY server.js .
CMD ["node", "server.js"]
```

Add a `.gitignore` with `node_modules`, then push the folder to a Git repository.

## 2. Create the database

1. Create a project.
2. Open **Databases**, then **New database**. Pick **PostgreSQL**, name it `Guest DB` and pick your
   project.
3. Copy the password. It is shown only once.
4. Open the database and its **Connect** tab, and copy the address. Put your password where it says
   `PASSWORD`.

## 3. Deploy the app

1. In the same project and environment, choose **New app** and give your repository. For a private
   one, [connect your Git host](/docs/git/) first.
2. Under **Env vars**, add the database address:

   ```
   DATABASE_URL=postgres://app:your-password@guest-db:5432/app
   ```

3. Name it `guestbook` and choose **Create and deploy**.

Podnest builds the image, starts it and waits for an answer. Then the deploy log says
**This version is live** and the address opens. Each visit counts one up.

If the first deploy fails with the error 500, the app could not reach the database. Check
`DATABASE_URL` on the app's **Env vars** tab, and that both are in the same environment.

## 4. Use your own domain

Add it on the app's **Domains** tab. See [your own domain](/docs/domains/own-domain/).

## 5. Back it up every day

1. [Add a place](/docs/databases/backup-stores/) for backups, best outside this server.
2. Open the database, the **Backups** tab, and choose **Make a schedule**. Pick every day, a time,
   your time zone and how many to keep.
3. Choose to back up now, and wait until it says **Check passed**.

Then read [undo a mistake in your data](/docs/guides/restore-data/).
