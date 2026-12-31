---
title: Scheduled jobs
description: Run a command in an app at set times.
sidebar:
  order: 9
---

Open the app and choose **Scheduled jobs**. A job has:

- a name and a command, which runs in the app in `/bin/sh`;
- a schedule of minute, hour, day, month and weekday. `0 3 * * *` is every day at 3:00, and
  `*/15 * * * *` is every 15 minutes;
- a time zone;
- a time limit in minutes.

You can also run it late if it was missed while Podnest was off, and let up to 4 runs go at once.

For a Compose project, open the project, choose **Scheduled jobs** and pick the **Service** that runs
the command. This is experimental.

Everyone who may see the app can read the command, so put secrets in an env var.
