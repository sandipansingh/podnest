---
title: Undo a mistake in your data
description: Bring a database back to an earlier backup, step by step.
sidebar:
  order: 2
---

Use this when data was deleted or changed by mistake. It needs a
[backup](/docs/databases/backups/) from before the mistake.

A restore **replaces all data** in the database. Everything added since the backup is taken out too.

1. Stop whatever is still writing wrong data, for example by stopping the app.
2. Open the database and the **Backups** tab.
3. Pick the newest backup from before the mistake. Prefer one that says **Check passed**.
4. Choose restore, read the question, and confirm.
5. Start the app again, and look at the data.

Podnest saves the data of the moment before as its own backup, and keeps it for 7 days. If you took
the wrong backup, or need a row that was added later, restore that one.

## Try it once before you need it

With the [guestbook](/docs/guides/app-with-database/):

1. Visit the page twice. It says visit number 2.
2. Back up the database now.
3. Visit twice more. It says 4.
4. Restore that backup.
5. Visit again. It says 3, so the data is from the backup.
