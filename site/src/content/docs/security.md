---
title: Security
description: How Podnest is designed to protect your server and secrets.
---

This page describes the design. It is not built yet, and no security review has been done.

- **The internet-facing part cannot control Docker.** A break-in there does not directly hand over
  the server.
- **Every change is checked and recorded.** It goes through one function that checks permission and
  writes an audit record.
- **Secrets are encrypted** in the database with AES-256-GCM. The key is a file on the server, kept
  outside the database. You will need to back up that file.
- **Access to your code stays with that code.** The token for a private repository is not given to
  its Git submodules, so submodules must be public.
- **Projects are kept apart.** Each one gets its own Docker network.
- **No telemetry.** Podnest does not report back to anyone.

Anyone with root access to your server can still read or replace everything on it.

Until the login gate arrives, anyone who has the link to a deploy address can open it.
