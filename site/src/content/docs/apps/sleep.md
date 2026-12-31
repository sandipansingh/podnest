---
title: Apps that sleep
description: Stop an app while nobody visits it, and start it again for the next visitor.
sidebar:
  order: 9
---

Open an app and choose **Sleep**. Under **Sleep after**, pick a time from 5 minutes to 7 days, and
save. It is off until you do. After that time without visitors, Podnest stops the app, so that it
uses no memory and no processor time. The next visitor wakes it up.

**Experimental**, from version 0.1.5-preview.4. Not tried on a second real server.

## The first visitor waits

- A person sees a short page until the app has started.
- A form or a program waits up to 30 seconds, and its request then arrives. After that it is asked to
  send it again.
- An app that needs more than 90 seconds to start does not wake.
- At most 3 apps of a team wake at the same time.

## What counts as a visit

Every request that reaches the app, and every connection that stays open, such as a WebSocket or a
download. Podnest's own uptime check does not count, and sends no alert while the app sleeps. A
checker outside of Podnest does count, and keeps the app awake. Visits at the address of a single
deploy do not count.

## Before you switch it on

- An app that sleeps does no work in the background.
- Other apps that call it directly get no answer. Let them call its public address.
- Nobody gets a message when it falls asleep, and everyone who may change the app can switch this on.
- These cannot sleep: apps with scheduled jobs, open ports or several copies, apps on several servers,
  [apps without a web page](/docs/apps/private-apps/), databases and Compose projects.
- A copy of an app starts without it.
