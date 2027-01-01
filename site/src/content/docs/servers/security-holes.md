---
title: Security holes
description: Hear about known holes in the programs inside your apps.
sidebar:
  order: 6
---

Somebody can find a hole in a program long after you deployed it. Podnest can look every night: it
compares the programs in the images of running apps, databases and Compose projects with a public
list of known holes. Nothing about your apps leaves the server.

**Experimental**, from version 0.1.5-preview.4. Not tried on a real server.

## A known fault in preview 4

In 0.1.5-preview.4 a check can fail with **The list of known holes could not be downloaded**. It can
happen on a server with a slow disk, and trying again probably does not help. Fixed in
0.1.5-preview.5: [update Podnest](/docs/operate/update/).

## Switch it on

It is off for each server until an owner of the first team switches it on: **Settings**, then
**Security holes**. Choose whether teams hear about **Critical and high holes** or **Only critical
holes**.

- A team hears about each hole once, and only if a newer version closes it. The page shows all holes.
- Messages go to [the places](/docs/integrations/notifications/) that get news about apps.
- A check needs 5 GB of free disk and up to 512 MB of memory for a while, and downloads about 2.5 GB
  each time.

## What to do

Open an app on the page. For your own app, update the programs or the base image that it names, and
deploy again. For a database or a ready image, change to a newer version of the image. The next check
sees it.

## Limits

- Podnest does not update anything by itself.
- Java libraries and previews are not checked.
- A program that the scanner does not know shows as **Cannot tell**.
