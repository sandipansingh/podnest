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

## Who your server talks to

A fresh install contacts only these addresses:

| Address | Why | When |
|---|---|---|
| `podnest.dev` | The install script | When you install |
| Your system's package source, `download.docker.com` | Docker and small tools, if they are missing | When you install |
| `ghcr.io`, `pkg-containers.githubusercontent.com` | Podnest itself | When you install or update. Once a day if you switch on "Say when a new version is out" |
| Docker Hub: `registry-1.docker.io`, `auth.docker.io`, `production.cloudfront.docker.com` | Caddy, the web server, and PostgreSQL if you choose it | When you install or update them |
| Let's Encrypt: `acme-v02.api.letsencrypt.org` | Certificates for your domains. If one fails, its test address `acme-staging-v02.api.letsencrypt.org` too | When a certificate is new or runs out |
| ZeroSSL: `acme.zerossl.com`, `api.zerossl.com` | Certificates too. It gets your email address | Only if Let's Encrypt fails and you set `PODNEST_CERTIFICATE_EMAIL` |
| Cloudflare: `one.one.one.one` | Tells the server its own public address | See below |

Podnest also asks your DNS server where your domains lead. With a free `sslip.io` address, that
question reaches sslip.io.

**Cloudflare.** Podnest warns you when the server got a new address and your domains still lead to the
old one. For that it asks once when it starts for the first time, and once after each restart of the
server. Without an answer, it asks again when Podnest starts the next time. Cloudflare sees only the
address of your server. You can switch this off under **Settings**, **General**. The installer asks
too, but only if the server knows just a private address and you did not give `--server-ip`. With
`--tls internal`, Podnest itself never asks.

If the address changes while the server keeps running, Podnest notices after the next restart of the
server. Inside an LXC container, such as on Proxmox, this can mean the next restart of its host.

Everything else comes with what you set up. For example, a build downloads its packages, an app from
an image asks that image's registry, and a backup goes to the storage you chose.
