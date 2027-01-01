---
title: Page check
description: Open the most visited pages before a new version goes live.
sidebar:
  order: 10
---

A new version can start well and still have lost a page. With this, Podnest opens the pages that
people really visit before the new version goes live. If one works in the live version and is broken
in the new one, the deploy fails, the live version stays, and the deploy names the page.

Open an app, choose **Page check**, and switch it on. It is off until you do. It also needs the
request log: switch that on under [Visitors](/docs/apps/visitors/).

**Experimental.** Not tried on a second server.

## What it opens

- Up to 20 pages with at least 5 views in the last 7 days, the most visited first. The page shows
  which ones.
- Each in the live version first, then in the new one, inside your server. This does not count as a
  visit.
- Without cookies, and without what stood after the `?` of an address.
- Never an address with a word such as logout, delete, cancel or unsubscribe, and never a page that
  you name there.

**Both versions use the same database.** If opening one of your pages changes something, name that
page, so that Podnest leaves it out.

## What stops a new version

Status 404, 410, or 500 and above, twice, while the live version still shows the page.

If you want the new version as it is, deploy it once more: after a deploy that was stopped this way,
the same version goes live without this check. A page that you took away for good, you can also name
under **Page check**. A commit that was live before is never stopped, so the way back from a bad
version stays open.

Everything else is only a note in the log of the deploy: a page that is slow, leads somewhere else or
asks for a login now.

## What it does not do

- It looks at the status of a page, not at what stands on it.
- It opens nothing at the first deploy, while the live version is stopped or asleep, and when you go
  back to an older version.
- A command that runs before going live has already run when the pages are opened. What it changed in
  your database stays.
- Not for private apps, workers, databases or Compose projects.
- A copy of an app starts without it.
