---
title: Sandboxes
description: Run code that nobody checked in a short-lived container.
sidebar:
  order: 16
---

:::caution
Experimental, and off until the owner of the install switches it on.
:::

A sandbox is a short-lived container for code that nobody checked, such as code from an AI. You start
one, run commands in it, and it ends by itself.

## How safe it is

**An ordinary container shares the kernel of its server.** Code that knows a hole in the kernel can
take over the server, with every app, database and secret on it. For code from strangers:

1. Install [gVisor](https://gvisor.dev/docs/user_guide/install/) on the server and register it in
   Docker as `runsc`. Podnest then uses it by itself.
2. Tick **Only with gVisor**, so that no sandbox starts without it.
3. Better still, choose a server that has nothing else on it.

## Switch it on

Choose **Settings**, then **Sandboxes**, then **Set up**. Tick **Teams may start sandboxes**, choose
how many may run, list the allowed images and save.

## Use one

Choose **New sandbox**, pick an image, the memory and the minutes, then **Start sandbox**. Type a
command and choose **Run**. The command runs with `sh` in the folder `/workspace`.

Programs can do the same over the [API](/docs/tools/api/), and AI apps through
[`podnest mcp`](/docs/tools/mcp/). They can also write and read files.

## Limits

| What | Limit |
|---|---|
| Network | None. With internet: no other app and no private network |
| Data | No secrets, env vars, volumes or folders of the server |
| Memory | 512 MB, from 128 to 2048, files included |
| Processor and processes | One core and 128 processes |
| Time | 15 minutes, up to 60. A command 30 seconds, up to 10 minutes |
| Output | The last 32 KB are kept. After 10 MB the command is stopped |
| Files over the API | 1 MB in one go |
| Number | 3 for each team and 5 together, until the owner changes it |

- **With internet, a sandbox can send out everything you put into it.** Put nothing into it that must
  not get out.
- Commands are kept in the history, so never put a secret in one.
- Files are gone when the sandbox ends. What commands wrote can be read for a day.
- A sandbox with internet starts only while the server's firewall is active.
- After a restart of Docker or the server, a sandbox is gone.
- Only the Owner role can do everything with sandboxes. Give others what they need with a
  [role of your own](/docs/teams/members-and-roles/).
