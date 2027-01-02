---
title: Apps
description: What an app is, and what happens when you deploy it.
sidebar:
  order: 1
---

An app is a program that Podnest runs. Most have an address, but [some need none](/docs/apps/private-apps/). It comes from a Git repository, a ready
Docker image, a [Dockerfile that you paste](/docs/guides/dockerfile/#paste-a-dockerfile), or a folder on
your computer.

## A deploy

1. Podnest builds the code. A ready image is downloaded instead.
2. It runs your command before going live, if you set one.
3. The new version starts next to the old one.
4. Podnest checks that it answers at the health check path.
5. Visitors move to the new version. The old one finishes its open requests.

If a step fails, the old version stays live. The deploy shows the reason and the build log.

## Changes that are not live yet

Much of what you change counts only from the next deploy. The page of an app or a Compose project then
says, for example, **3 changes wait for the next deploy**. **Show changes** lists what is live, what
comes, and who changed it when. **Deploy now** makes them live. If automatic deploys are paused, the
line says that the changes are not live.

- A secret, or a file that may hold passwords, only shows that it changed.
- Podnest cannot tell whether a value in a [secret store](/docs/apps/secret-stores/) changed.
- For a version that was deployed before Podnest had this, only env vars are compared until the next
  deploy.
- Without the right to read env vars, you only see how many more changes there are.
- Databases and one-click services do not show this.

This works from version 0.1.5-preview.4.

## Deploy all

From version 0.1.5-preview.6, **Deploy all** on the project page deploys every app and Compose project of the
environment you look at. You need the right to deploy.

Apps that are live already are left alone unless you tick them. Stopped apps and some others are left
out, and the window says why. [Quiet times](/docs/apps/deploy-times/) still count. There is no undo.

## Start, stop and restart

On the app's page you can **Restart** or **Stop** an app without a new deploy, and **Start** it again.

On the project page, **More** has **Stop all** and **Start all** for the environment you look at, such
as one for tests over night. Databases go on. If you undo **Stop all**, only what it stopped starts
again.

A stopped app stays stopped when a new version arrives. A deploy still runs the command before going
live, and starts the new version for some seconds to check it. Remember this if you stopped an app to
keep its database still.

## Delete

Choose **Settings**, then **Delete app**. The app stops and waits 7 days in the bin, where you can
restore it.
