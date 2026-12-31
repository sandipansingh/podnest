---
title: Timeline
description: See deploys, changes, alerts and usage together, to find what broke an app.
sidebar:
  order: 10
---

Open an app and choose **Timeline**. It puts the app's deploys, the changes that people made, its
alerts and its processor and memory use under each other, for the last hour, day, week or month.

Below the picture is a list of the same events. An alert that came within an hour after a deploy or a
change says so, such as which change it followed. That is a hint, not proof that one caused the other.

- A change shows what was changed, not secret values.
- You see only what your role may see. The page says when something is left out.
- Usage is there only if [site checks and usage](/docs/servers/monitoring/) are on.
- A domain, volume or scheduled job that was deleted for good is missing with its changes.

This is **experimental**, newer than version 0.1.5-preview.3.
