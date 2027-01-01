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

Tick **An AI uses this key** for an AI tool. Risky changes then wait until a person approves them
under **Settings**, then **Approvals**. This stays as it is for that key.
