---
title: Self-repair
description: Restart an app that runs but no longer answers.
sidebar:
  order: 10
---

Open an app, choose **Self-repair**, and switch it on. It is off until you do.

Podnest then asks the app once a minute, inside its network, at its health check path. After three
tries without any answer, and at least the app's health check time, it restarts the same container,
so files outside volumes stay. It tells your team.

**Experimental**, after version 0.1.5-preview.4. Not tried on a second server.

## What it does not do

- Any answer counts, also an error page. It finds apps that hang, not apps that answer wrongly.
- An app that never answered since its deploy is left alone.
- At most 3 restarts in an hour and 10 in a day. If 3 in a row do not help, Podnest stops, and tells
  the team. It starts again when the app has answered for about 5 minutes, or after a new version.
- A restart cuts off the requests that are open.
- It leaves alone an app that is stopped, asleep, in maintenance, or being deployed, moved or
  restored.
- Not for workers, databases or Compose projects. Copies on other servers are not checked.
- A copy of an app starts without it.
