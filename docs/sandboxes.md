# Sandboxes

A sandbox is a short-lived container for code that nobody checked, such as from an AI. It is started
over the API or by `podnest mcp`: create one, run commands, write and read files, stop it. It also
ends by itself.

**Sandboxes are off.** Only the owner of the install can turn them on:

```
PUT /api/v1/sandbox-settings
{ "enabled": true, "server_id": "srv_local", "only_gvisor": false, "per_team": 3, "at_once": 5,
  "images": ["python:3.13-slim", "node:24-slim", "alpine:3.22"] }
```

## How safe is it?

**An ordinary container shares the kernel of its server.** The limits below keep code in as long as
the kernel has no hole. Code that knows such a hole can take over the server, with every app, database
and secret on it. So for code from strangers:

1. Install [gVisor](https://gvisor.dev/docs/user_guide/install/) on the server and register it in
   Docker as `runsc`. Podnest then uses it by itself. gVisor puts a second kernel, a small one of its
   own, between the code and the server.
2. Set `only_gvisor`, so that no sandbox starts without it.
3. Better still, use a server of its own, with nothing else on it: set `server_id`. It has to be a
   server for all teams, or one of the team that owns the install.

Every sandbox says in `isolation` what it is: `gvisor` or `container`.

## The limits

| What | Limit |
|---|---|
| Network | None at all. With `internet`, a network of its own behind Podnest's firewall: no other app, no private network, nothing of the server but its web ports 80 and 443, and no cloud keys. If the firewall is not active, it does not start |
| Rights | Its own user, never root. No capabilities, and no way to get more |
| Data | No secrets, no env vars of Podnest, no volumes, no folders of the server |
| Disk | The image cannot be written. `/workspace` gets half of the memory and `/tmp` a quarter, both in memory, with 20,000 files each |
| Memory | 512 MB, from 128 to 2048, files included. No swap |
| Processor | One core, and it steps back when the server is busy |
| Processes | 128 |
| Time | 15 minutes, up to 60. A command 30 seconds, up to 10 minutes |
| Output | The last 32 KB are kept. After 10 MB the command is stopped |
| Files | 1 MB in one go |
| Number | 3 for each team and 5 together. The owner of the install changes this |
| Images | Only those on the owner's list. An image that asks for volumes is refused |

## Good to know

- **With internet, a sandbox can send out everything that is put into it.** An AI needs a person's
  approval to make one with internet, but not for what it then does in there. It also needs none to
  use one that is already open in its team, such as one that a person made for something else. So put
  nothing into a sandbox with internet that must not get out. Nothing limits how much it sends, or to
  whom.
- When a command takes too long, everything that runs in the sandbox is stopped. The files stay.
- The memory of sandboxes does not count in the limits of a team: 3 with 2 GB are 6 GB on top.
- Too much memory can end the whole sandbox, with gVisor nearly always.
- After a restart of Podnest, a command that ran is stopped and not started again. The sandbox itself
  goes on. After a restart of Docker or the server, it is gone.
- When Podnest is not running, a sandbox still ends, 30 seconds after its time.
- Commands are in the audit log, so never put a secret in one. What is in a file is not.
- What a command wrote can be read for a day after the end. Files are gone with the sandbox.
- One sandbox does one thing at a time, in the order it was asked for.
- Needed permissions: `sandboxes.create`, `sandboxes.run`, `sandboxes.stop`, and `sandboxes.read` for
  what came out. Only the Owner role has all of them; give them to others with a role of your own.
- Two installs of Podnest on one Docker would remove each other's sandboxes.

## How it works

`web` only writes down what should happen, and `engine` does it (`crates/engine/src/sandboxes`).
The first process of a sandbox waits for its end, as another user than the code, so the code cannot
stop it. Every 10 seconds `engine` ends what is over, and removes each container and network that
belongs to no sandbox, such as after a crash. It tests the firewall from inside the new network
before each start with internet: nothing listens on port 9 of the server, so an answer means that
there is no firewall.
