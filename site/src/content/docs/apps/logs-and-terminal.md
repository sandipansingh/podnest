---
title: Logs, terminal and files
description: See what an app writes, and look inside it.
sidebar:
  order: 10
---

## Logs

**Logs** shows what the app writes, as it comes. You can search it, show only error output or a time
range, pause, and download. The build log of each version is under **Deploys**.

It starts with the last 1,000 lines. If you search or choose a time that reaches further back,
**Load older lines** gets more, up to 40,000. An app that writes very much has older ones only under
**Older logs**.

A line is red if it says itself that it is an error, such as `ERROR: no route` or
`{"level":"error"}`.

## Older logs

The live log holds only what the running version still has. To keep lines longer, open **Logs**,
choose **Older logs**, then **Keep logs**, and pick how long: 1 to 30 days. It is off until you do.
This works from version 0.1.5-preview.5, and is experimental.

It works for apps, Compose projects, one-click services and databases, not SQLite. You then also see
what earlier versions wrote, and can search by text, time and output, and download the lines.

- Podnest saves them on its own server, at most 100 MB for each service and 1 GB for all together.
  The oldest lines go first.
- Nothing is saved while less than 2 GB are free on the disk. An app that writes thousands of lines a
  second can have gaps.
- Env values are hidden before a line is saved. Anything else that your app writes is saved as it is,
  also data of visitors.
- Saved lines are not in any backup, and a copy of a service starts without them.
- **Delete saved lines** has no undo.
- For a database, you need the right to change it. An AI cannot read these.

## Terminal and files

**Terminal** opens a shell inside the running app, and **Files** shows its files.

- An image without a shell has no terminal.
- Closing a terminal ends what runs in it. Somebody can still leave a program running on purpose, so
  after you take a role away from a person you do not trust, restart the app.
- From version 0.1.5-preview.5, an app's terminal goes on for 2 minutes after you open another page, reload
  or lose the internet, and is there when you come back in the same browser tab. **Close terminal** or
  signing out ends it at once. Closing the browser tab leaves no way back.
- In **Files** you can upload several files at once, make folders and rename. A file can have up to 1 GB.
  A large one comes in full or not at all.
- Only a new name can be undone. Podnest keeps no copy of a file that you replace or delete.

To run commands on the server itself, see [Server terminal](/docs/servers/terminal/).
