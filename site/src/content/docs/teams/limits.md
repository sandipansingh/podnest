---
title: Limits
description: The most memory, processor cores and services a team or project may use.
sidebar:
  order: 3
---

Under your team, open **Limits** and choose **Set a limit**: processor cores, memory, or the number
of apps and services. A limit counts for the next change. What already runs goes on.

A command that you run once, and a scheduled job that runs in a container of its own, count too while
they run. A job that does not fit is skipped, and its page says why. An app that only has scheduled jobs
counts only while one runs. A job is also skipped if 10 jobs and commands of the team run in containers
of their own already.

Only the owner of the install sets the limit of a whole team. Limits for disk space are not built
yet, and databases are not checked against limits yet.

## Defaults for new apps

A new app gets 512 MB of memory and no limit for the processor. Under **New apps** on the same page,
the owner of a team can choose other numbers. They are filled in when somebody makes an app, and can
be changed there. Apps that are there already stay as they are. Compose projects, databases and
one-click services do not use these defaults.
