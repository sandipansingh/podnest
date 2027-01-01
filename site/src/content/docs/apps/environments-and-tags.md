---
title: Environments, tags and notes
description: Keep production apart, group apps, and write down what others should know.
sidebar:
  order: 12
---

## Environments

Each project has environments, such as production and staging. Each has its own apps, databases and
env vars. Add one with **New environment** in the project. Roles can differ for each project.

## Tags

A tag has a name and a color. Make them under **Settings**, then **Tags**, and add them to apps to find them.

## A note and an own icon

Under **Settings**, then **Note and icon**, you can write a note for others, such as "Ask Dana before
you restart this". It stands on top of the app's page.

- A note is plain text with at most 2,000 characters.
- Everybody who may see the app can read it, so write no passwords into it.
- An icon can be a PNG, JPEG or WebP picture. Your browser makes it small before it is sent. The API
  takes only PNG and WebP, up to 100 KB and 512 pixels.
- Both also work for databases, Compose projects and one-click services, and a copy of an app gets
  them too. A preview, and an export to a file, do not.
