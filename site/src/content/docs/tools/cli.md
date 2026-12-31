---
title: Command line
description: Deploy and manage apps with the podnest program.
---

`podnest` uses only Podnest's public API.

There is no ready download of the command line yet, so build it from the code:

```sh
git clone https://github.com/sandipansingh/podnest
cd podnest
cargo build --release -p podnest-cli
```

The program is `target/release/podnest`.

## Sign in

Make an [API key](/docs/teams/api-keys/) in the dashboard, then:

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
| `podnest doctor` | Finds problems with the server. `--fix` repairs what it can, asking first |
| `podnest list` | Lists apps, databases and services |
| `podnest link` | Chooses which app this folder is |
| `podnest open` | Opens the app in the browser |
| `podnest logs` | Shows what the app writes, as it comes |
| `podnest env` | Shows env vars. `env set NAME=value` and `env unset NAME` change them |
| `podnest deploys` | Lists the last deploys |
| `podnest deploy` | Deploys the newest commit of an app from Git |
| `podnest cancel` | Stops a deploy that is not over |
| `podnest rollback` | Goes back to an earlier deploy |
| `podnest resume` | Lets new deploys go live again after a rollback |
| `podnest restart`, `stop`, `start` | Restarts, stops or starts the app |
| `podnest undo` | Takes a change back, by the ID shown after it |
| `podnest api` | Calls any route of the [API](/docs/tools/api/) |
| `podnest mcp` | Serves an [AI app](/docs/tools/mcp/) |

`env` and `dev` never get values from a [secret store](/docs/apps/secret-stores/). `dev` asks you to
type them.

Most commands use the app of the folder, or the one you name with `-s`. `podnest <command> --help`
shows every option. A change that waits for a person's approval ends with exit code 3.
