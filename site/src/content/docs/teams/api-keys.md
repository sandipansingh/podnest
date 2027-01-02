---
title: API keys
description: Keys for the command line, scripts and AI tools.
sidebar:
  order: 8
---

Open **Settings**, then **API keys**, and choose **New key**. Name it, pick the team and where it works, and how long
it works. Under **What it may do**, choose at least one box: a key without any is refused. A key can never do more
than the person it belongs to. Copy it when it is made.

| For | Choose |
|---|---|
| The [command line](/docs/tools/cli/), [Terraform](/docs/tools/terraform/) and scripts that change things | **Everything**, or only the parts they change |
| Looking only, such as `podnest logs` and `podnest doctor` | **Read everything** |

Your keys stop when you leave the team. Whoever removes somebody sees the names of those keys first.

## A key that belongs to the team

For a program such as Terraform or a build server, an owner can tick **The key belongs to the team**.
It then depends on no person, so it goes on working when its maker leaves or when the team requires
two-factor codes.

- It can do what you tick for it, in this team only, and nobody can change it afterwards.
- Everybody who may read the team's keys sees it in the list. An owner can delete it.
- Somebody who left may still know it. If so, delete it and make a new one.
- It cannot make other keys or teams, and it cannot open a terminal.

## Keys for AI tools

Tick **An AI uses this key** for an AI tool. Risky changes then wait until a person approves them
under **Settings**, then **Approvals**. This stays as it is for that key.
