---
title: Room to save
description: Find apps that nobody visits, and apps that may use far more memory than they need.
sidebar:
  order: 8
---

A server fills up with old tests and apps that nobody opens any more. Podnest can name them. It changes
nothing by itself.

It comes after version 0.1.5-preview.8, and is **experimental**. Choose **Settings**, then **Room to
save**.

## Apps that nobody visits

An app is listed if no person opened a page of it in 14 to 30 days, and it had no new version in the
last 14 days. This needs [Visitors](/docs/apps/visitors/) to be on for the app.

Podnest also shows how often programs asked. An API has no visitors who open pages, but it can have
many users. Look at this number before you stop something.

## Apps with a high memory limit

An app is listed if its limit is at least twice as high as it needs. Podnest takes the most it used in
the last days, and adds half as much again. This needs
[monitoring](/docs/servers/monitoring/) to be on for at least 7 days.

A lower limit frees no memory today. It stops an app with a fault from taking the memory of all others.

## Limits

- Podnest measures once a minute. An app that needs much more memory for a few seconds, such as at a
  start, can need a higher limit than the page says.
- Only apps are looked at, not databases, Compose projects and apps with several copies.
- It is about the last 30 days. An app that is used once a year looks forgotten.
