---
title: Without the dashboard
description: Run only the API, for the podnest program, scripts and AI tools.
sidebar:
  order: 6
---

Podnest can run without its web pages. The API, the [command line](/docs/tools/cli/), the
[MCP server](/docs/tools/mcp/) and your apps work as before.

Podnest is an early preview, and this part is experimental: it was tested by programs, not yet on a
real server. It needs version 0.1.5-preview.8 or newer. An older version starts with the dashboard,
whatever you choose here.

## Switch it off or on

For a new server, from version 0.1.5-preview.8:

```sh
curl -fsSL https://podnest.dev/install.sh | sh -s -- --no-dashboard
```

On a server that has Podnest, set this line in `/opt/podnest/.env`:

```text
PODNEST_DASHBOARD=off
```

Then run:

```sh
sudo podnest-admin start
```

Your apps keep running. `PODNEST_DASHBOARD=on` and the same command bring the pages back. Updates
keep your choice.

## Make the first account and a key

Skip this if you made an API key before you switched the dashboard off.

The installer prints a code that works once. Put it in here, with your own address, email and
password:

```sh
api=https://deploy.example.com/api/v1

curl -fsS -c podnest-cookie "$api/setup" -H "Content-Type: application/json" -d @- <<'JSON'
{ "token": "THE CODE", "name": "Ada", "email": "ada@example.com", "password": "a long password" }
JSON
```

Now ask for the ID of your team:

```sh
curl -fsS -b podnest-cookie "$api/teams"
```

And make a key. `*` lets it do everything that you may do:

```sh
curl -fsS -b podnest-cookie "$api/api-keys" -H "Content-Type: application/json" -d @- <<'JSON'
{ "team_id": "THE TEAM ID", "name": "My computer", "permissions": ["*"] }
JSON
rm podnest-cookie
```

The answer shows the key once, as `token`. Use it with `podnest login deploy.example.com`.

For another key later, sign in with your email and password first:

```sh
curl -fsS -c podnest-cookie "$api/sign-in" -H "Content-Type: application/json" -d @- <<'JSON'
{ "email": "ada@example.com", "password": "a long password" }
JSON
```

## What needs the pages

Switch the dashboard on for these, and off again when you are done:

- Connecting GitHub.
- Accepting an invite.
- Signing in with a passkey, a company login or another account.

Visitors cannot sign in to apps that are behind Podnest's login page while the dashboard is off.
Those apps stay closed. Use a password for the app instead.
