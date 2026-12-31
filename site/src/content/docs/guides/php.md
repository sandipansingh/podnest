---
title: PHP
description: Deploy a PHP app.
---

Podnest's [sample app](https://github.com/sandipansingh/podnest/tree/main/samples/php) for this is
built with no settings changed.

| Step | Command |
|---|---|
| Prepare | nothing |
| Start | `php -S 0.0.0.0:$PORT index.php` |

## Deploy it

1. Put the code in a Git repository.
2. In your project choose **New app** and give the repository. For a private one,
   [connect your Git host](/docs/git/) first.
3. Leave **How to build** on **Find out by itself**, and deploy.

Without Git, run [`podnest up`](/docs/tools/cli/) in the folder.

## Your app must

Listen on `0.0.0.0`, at the port in the variable `PORT`, and answer at the health check path without
a server error. See [builds](/docs/apps/builds/).
