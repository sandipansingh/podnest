---
title: When memory runs out
description: Choose which apps sleep first when a server has almost no free memory.
sidebar:
  order: 10
---

When a server runs out of memory, Linux stops some program, and that can be your most important app.
Here you choose what can wait instead. Open an app and choose **Low memory**:

- **Stays on**: Podnest never stops it because of memory. Every app starts like this.
- **Sleeps first**: for what can wait, such as a test or a demo.
- **Sleeps if that is not enough**: only after those that sleep first.

Nothing ever sleeps because of memory until you choose it, and then only that app.

**Experimental**, newer than version 0.1.5-preview.9. Not tried on a real server that runs out of
memory.

## What happens

1. Less than a tenth of the server's memory is free for 3 minutes, and less than 1 GB.
2. One app sleeps. Of several with the same choice, it is the one that nobody visited for the longest
   time. An app with an open request or connection stays on.
3. If memory is still low 3 minutes later, the next one follows.
4. The next visitor wakes the app, also while memory is low. After that it stays on for at least 10
   minutes.

Your team gets a message when an app falls asleep, at most once a day for each app. An app does not
wake up by itself when there is memory again.

## Good to know

- Memory that fills up within seconds is too fast for this. Give such an app a
  [memory limit](/docs/apps/settings/).
- What is true for [apps that sleep](/docs/apps/sleep/) is true here too: no work in the background,
  and no answer to other apps that call it directly.
- These cannot sleep: databases, Compose projects, apps without an address, and apps with scheduled
  jobs, open ports or several copies.
- Teams that share a server choose for themselves. Your app never sleeps because of what another team
  chose.
