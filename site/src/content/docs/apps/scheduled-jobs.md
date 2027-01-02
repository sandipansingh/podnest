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

From version 0.1.5-preview.11, a job can have a **User**, such as `www-data` or `33`, for a program that
refuses to run as root. Without one it runs as the user of the container.

Some images have no `/bin/sh`, such as SurrealDB or a small image of a Go program. From version
0.1.5-preview.11, choose **Run without a shell** for them. The command is then a program with its
arguments, such as `/app report --all`. It starts in a new container with the env vars, volumes and
limits of the app or service, which is removed when it ends. Names such as `$PORT` are not replaced, and
it reaches the service itself by its name, not by `localhost`. It does not work for databases, servers and
Docker Swarm.

A job runs in the container of the app, so a deploy cuts it off. From version 0.1.5-preview.11, choose
**Run in a fresh copy** to give it a new container, with the env vars, volumes and limits of the app. It
goes on while you deploy. What it writes outside of a volume is gone when it ends.

You can also run it late if it was missed while Podnest was off, and let up to 4 runs go at once.

A repository of scripts does not need a program that runs all the time: see
[an app that only has scheduled jobs](/docs/apps/private-apps/#nobody-it-only-has-scheduled-jobs).

For a Compose project, open the project, choose **Scheduled jobs** and pick the **Service** that runs
the command. This is experimental.

From version 0.1.5-preview.11, **Runs** shows what a job writes while it runs, and **Stop** ends a run.
What it did until then stays, nobody gets a message, and the job runs again at its next time.

All jobs that you can see, of every app and server, stand under **Settings > Scheduled jobs**, the next
one first (also from version 0.1.5-preview.11).

Everyone who may see the app can read the command, so put secrets in an env var.

## Run a command once

For a database migration or a clean-up, use **Run a command** on the same page. This is experimental,
from version 0.1.5-preview.4. Podnest then:

1. starts a new container from the version that is live, with the env vars, volumes and limits of the app;
2. runs the command in it, in `/bin/sh`, and shows what it writes while it runs;
3. removes the container and keeps the result in the history.

The app itself goes on untouched, and the copy has no public address.

- You need the right to open a terminal in the app. An AI needs the approval of a person each time.
- The command is stopped after 60 minutes, or after the limit you choose, up to a day. **Stop** ends it
  sooner. What it did until then stays.
- The volumes are the real ones, not a copy. A backup or restore of them ends a command that runs.
- The history has the last 50 commands, with the last 32 KB each one wrote. Values of env vars are
  hidden in it.
- Up to 3 commands run or wait for one app at a time.
- The image needs `/bin/sh`. Compose projects, databases and graphics cards do not work with it yet.

## Messages

From version 0.1.5-preview.5, your team can get [a message](/docs/integrations/notifications/) when a job fails,
takes too long, is cut off or does not run, and one when it works again. The output is never in the
message: the job's page has it. A failed run that you started by hand sends nothing.

