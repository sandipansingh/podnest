---
title: Updates of an image
description: Hear about a newer version of an app's image, or update by itself at a set hour.
sidebar:
  order: 7
---

For an app that runs a ready image, open the **Updates** tab. Under **When a newer version is out**,
choose:

- **Do nothing.** This is the default.
- **Tell the team.** One message for each newer version.
- **Update by itself**, at the hour and time zone you choose. It is a normal deploy, so the old
  version stays live if the new one does not work.

**Experimental**, after version 0.1.5-preview.4. Not tried with a real registry such as Docker Hub.

## What counts as newer

Podnest asks the registry every 6 hours, and only about the same name: `ghost:6` gets a newer
`ghost:6`, never `ghost:7`. An image named by its digest never changes.

**Whoever publishes the image decides what runs.** Switch updates on only for publishers you trust.

## Good to know

- An update also makes your saved changes live.
- It waits while automatic deploys are paused, while the app is stopped or moving, or when you changed
  its image and did not deploy yet.
- A version that failed is not tried again. If Podnest was off at the hour, it waits for the next day.
- [One-click services](/docs/compose/one-click/) can only tell the team. Their new versions come with
  updates of Podnest. Compose projects are not part of this.
- A copy of an app starts without it.
