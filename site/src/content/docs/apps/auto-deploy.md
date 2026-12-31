---
title: Deploy on push, on a tag, or from a link
description: Start deploys by themselves.
sidebar:
  order: 7
---

Messages from Git hosts were tested with stand-ins, not with real accounts, so treat pushes as
experimental.

## On a push or a tag

This needs a connection to your Git host, with its messages switched on. In the app's **Settings**,
choose **Deploy when someone pushes**:

- **New commits on the branch**, or
- **A new tag**. The highest version deploys, not the tag pushed last.

With **Only if one of these changed**, list folders or files, one on each line, such as `apps/web`.
They count from the top of the repository, not from the app's folder. A `!` in front leaves one out.

Your Git host shows next to each commit how its deploy went. Everyone who can read the repository
sees the names of the project, environment and app there, and the address of your dashboard. For a
public repository that is everyone.

## From a link (deploy hooks)

A deploy hook lets another program start a deploy. Open the app's **Settings**. Under **Deploy
hooks**, type a name and choose **Create deploy hook**. Copy the address. It is shown only once. The
other program calls it with `POST`:

```sh
curl -X POST https://deploy.example.com/api/v1/hooks/deploy/YOUR-TOKEN
```

Anyone who has the address can deploy the app, so keep it private.
