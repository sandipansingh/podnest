---
title: Apps
description: What an app is, and what happens when you deploy it.
sidebar:
  order: 1
---

An app is a program that Podnest runs and gives an address. It comes from a Git repository, a ready
Docker image, a [Dockerfile that you paste](/docs/guides/dockerfile/#paste-a-dockerfile), or a folder on
your computer.

## A deploy

1. Podnest builds the code. A ready image is downloaded instead.
2. It runs your command before going live, if you set one.
3. The new version starts next to the old one.
4. Podnest checks that it answers at the health check path.
5. Visitors move to the new version. The old one finishes its open requests.

If a step fails, the old version stays live. The deploy shows the reason and the build log.

## Start, stop and restart

On the app's page you can **Restart** or **Stop** an app without a new deploy, and **Start** it again.

A stopped app stays stopped when a new version arrives. A deploy still runs the command before going
live, and starts the new version for some seconds to check it. Remember this if you stopped an app to
keep its database still.

## Delete

Choose **Settings**, then **Delete app**. The app stops and waits 7 days in the bin, where you can
restore it.
