---
title: Command line
description: Deploy and manage apps with the podnest program.
---

`podnest` uses only Podnest's public API.

It is a preview, like Podnest itself.

## Install

On macOS and Linux:

```sh
curl -fsSL https://podnest.dev/cli.sh | sh
```

It goes to `~/.local/bin` and needs no root. If your terminal does not look there, the script says
which line to add.

On Windows, in PowerShell:

```powershell
irm https://podnest.dev/cli.ps1 | iex
```

It goes to `%LOCALAPPDATA%\Programs\podnest`.

Run the same line again to update. Set `PODNEST_VERSION`, such as `0.1.5-preview.2`, to take one
version, and `PODNEST_INSTALL_DIR` to use another folder. To remove `podnest`, delete the file.

### By hand

The files and `SHA256SUMS` are on the [releases page](https://github.com/sandipansingh/podnest/releases),
for macOS on Apple and Intel chips, Linux on x86_64 and ARM, and Windows on x86_64.

- The programs are not signed by Apple or Microsoft, so a file that you download with a browser can
  bring up a warning.
- The checksum finds a broken download. It does not show that nobody changed the release.
- `podnest dev` was not tested on Windows.

## Sign in

Make an [API key](/docs/teams/api-keys/) in the dashboard. To deploy and change apps, choose
**Everything** under **What it may do**. Then:

```sh
podnest login deploy.example.com
```

Paste the key when asked. For scripts, set `PODNEST_URL` and `PODNEST_API_KEY` instead. `logout`
forgets a key, and `use` switches between servers.

## Commands

| Command | Does |
|---|---|
| `podnest up` | Deploys this folder, without Git. A new app and project are made if needed |
| `podnest dev` | Runs the app on your computer, with its settings and a private tunnel to its databases |
| `podnest db` | Opens a database on your computer through a private tunnel |
| `podnest doctor` | Finds problems with the server. `--fix` repairs what it can, asking first |
| `podnest list` | Lists apps, databases and services |
| `podnest link` | Chooses which app this folder is |
| `podnest open` | Opens the app in the browser |
| `podnest logs` | Shows what the app writes, as it comes |
| `podnest env` | Shows env vars. `env set NAME=value` and `env unset NAME` change them |
| `podnest deploys` | Lists the last deploys |
| `podnest deploy` | Deploys again: the newest commit from Git, the image, or the files of the last `podnest up` |
| `podnest cancel` | Stops a deploy that is not over |
| `podnest rollback` | Goes back to an earlier deploy |
| `podnest resume` | Lets new deploys go live again after a rollback |
| `podnest restart`, `stop`, `start` | Restarts, stops or starts the app |
| `podnest undo` | Takes a change back, by the ID shown after it |
| `podnest api` | Calls any route of the [API](/docs/tools/api/) |
| `podnest mcp` | Serves an [AI app](/docs/tools/mcp/) |

`dev` runs the script `dev` of `package.json`, or the command you write after two dashes, such as
`podnest dev -- node server.js`. The server never shows secrets, so `dev` asks for them once and keeps
them in `.podnest/dev.env` in the app's folder. Git leaves that folder out. For a
[connected database](/docs/databases/connect/#from-your-own-computer) it asks only for the password.

`podnest db <name>` keeps a [database](/docs/databases/connect/#from-your-own-computer) open until you
press Ctrl+C. It asks first if the database is in production.

`env` and `dev` never get values from a [secret store](/docs/apps/secret-stores/). `dev` asks you to
type them.

Most commands use the app of the folder, or the one you name with `-s`. `podnest <command> --help`
shows every option. A change that waits for a person's approval ends with exit code 3.
