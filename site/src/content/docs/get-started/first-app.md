---
title: Deploy your first app
description: Create a project, deploy an app, and see that it is live.
sidebar:
  order: 2
---

This takes a few minutes on a fresh install. Apps live in **projects**, and each project has
environments, such as production.

## Create a project

1. Sign in to the dashboard.
2. Choose **Projects**, then **New project**.
3. Type a name and choose **Create project**.

## Deploy a ready image

1. In the project, choose **New app**.
2. Under **Where it comes from**, choose **Docker image**.
3. Type `nginx:1.29` as the image.
4. Type a name, such as `welcome`. It is also the start of the app's address.
5. Choose **Create and deploy**.

Podnest uses the port that the image names. For nginx that is 80, so there is nothing to set.

![The New app page with a Docker image and a name filled in](../../../assets/docs/new-app.png)

When the app says **Live**, choose **Visit**. You see nginx's welcome page at
`https://welcome.apps.example.com`, under your own apps domain. The first visit can take a moment,
while the certificate is made.

![The app page of welcome, which says Live](../../../assets/docs/app-live.png)

## Deploy from Git

1. Choose **New app** again, and keep **Git repository**.
2. In **Repository**, type the address, or `owner/name` for GitHub. To try a sample, type
   `sandipansingh/podnest`, open **More settings** and set **Folder of the app** to
   `samples/dockerfile`.
3. Type a name and choose **Create and deploy**.

A public repository works right away. For a private one, connect its Git host first.

## Settings you may need

| Setting | What it does |
|---|---|
| **Port** | Where your app listens. Without it: the variable `PORT`, then the image's own port, then 8080 |
| **Health check path** | A new version goes live when this address answers without a server error |
| **Env vars** | One `NAME=value` on each line. They are saved as secrets |
| **Command before going live** | Runs once in each new version, such as a database migration |

Your app must listen on `0.0.0.0`, not only on `localhost`.

Files that an app writes to its own disk are lost with the next deploy. Add a volume to keep them.

## If a deploy fails

The old version stays live. Open the deploy to read why it failed, and open **Logs** to see what the
app wrote.

Next: [add your own domain](/docs/domains/own-domain/).
