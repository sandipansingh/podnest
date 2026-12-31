---
title: Vite
description: Deploy a Vite app.
---

Podnest's [sample app](https://github.com/sandipansingh/podnest/tree/main/samples/vite) for this is
built with no settings changed.

| Step | Command |
|---|---|
| Prepare | `npm ci && npm run build` |
| Start | `npm run preview` |

To serve only the built files, without a running program, set **Output folder** to `dist` in the
app's settings. Pages such as `/about` then work too. If your repository already holds the built
files, choose **Finished files, without a build** and switch on **Single-page app**.

## Deploy it

1. Put the code in a Git repository.
2. In your project choose **New app** and give the repository. For a private one,
   [connect your Git host](/docs/git/) first.
3. Leave **How to build** on **Find out by itself**, and deploy.

Without Git, run [`podnest up`](/docs/tools/cli/) in the folder.

## Your app must

Listen on `0.0.0.0`, at the port in the variable `PORT`, and answer at the health check path without
a server error. See [builds](/docs/apps/builds/).
