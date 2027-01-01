---
title: Environments, tags and notes
description: Keep production apart, group apps, and write down what others should know.
sidebar:
  order: 12
---

## Environments

Each project has environments, such as production and staging. Each has its own apps, databases and
env vars. Add one with **New environment** in the project. Roles can differ for each project.

### Compare two environments

Once a project has two environments, it has the tab **Compare**. It shows which apps and databases are only in
one of them, and which settings, sources and env vars differ. Use it before you bring something from
staging to production.

- Apps and databases belong together if they have the same name.
- An env var is only called different or missing. Its value is not shown.
- A secret that is in both is named, but not compared. Podnest does not say whether it is the same.
- Domains, servers, volumes and scheduled jobs are not compared, and previews cannot be chosen.
- You need to be allowed to see both environments.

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
