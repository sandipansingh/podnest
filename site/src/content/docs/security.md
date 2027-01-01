---
title: Security
description: How Podnest protects your server and secrets.
---

Parts of Podnest were reviewed by a second reader. There has been no outside security audit.

- **The internet-facing part cannot control Docker.** A break-in there does not directly hand over
  the server.
- **Every change is checked and recorded.** It goes through one function that checks permission and
  writes an audit record.
- **Secrets are encrypted** in the database with AES-256-GCM. The key is a file on the server, kept
  outside the database. You will need to back up that file.
- **Access to your code stays with that code.** The token for a private repository is not given to
  its Git submodules. A person must name each private one in the app's settings.
- **Projects are kept apart.** Each one gets its own Docker network.
- **No telemetry.** Podnest does not report back to anyone.

Anyone with root access to your server can still read or replace everything on it.

Anyone who has the address of an app can open it, unless you switch on the
[login gate](/docs/domains/addresses/) or set a password.
