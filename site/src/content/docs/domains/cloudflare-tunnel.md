---
title: Cloudflare Tunnel
description: Reach a server that visitors cannot connect to, such as one at home.
sidebar:
  order: 5
---

:::caution
Experimental. It was never tried with a real Cloudflare account.
:::

A tunnel connects your server to Cloudflare, so visitors need no open port on your side. Set it up on
the server's page under **Cloudflare Tunnel**. It works on Podnest's own server only.

- Use a domain such as `example.com` as the apps domain. Cloudflare's free certificate covers only one
  level, so `*.apps.example.com` needs a paid certificate.
- Podnest never changes a DNS record that already leads elsewhere. Remove it yourself.
- If a tunnel that worked is lost, the server stays closed, unless you switch on **If the tunnel is
  lost, let visitors reach the server directly**. That shows the server's address to everyone.
- A new token that never connected opens the server after 2 minutes, so you are not locked out.

If nobody can reach Podnest, switch the tunnel off on the server:

```sh
sudo podnest-admin tunnel-off
```
