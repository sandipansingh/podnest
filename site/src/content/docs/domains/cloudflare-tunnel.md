---
title: Cloudflare Tunnel
description: Reach a server that visitors cannot connect to, such as one at home.
sidebar:
  order: 5
---

:::caution
Experimental. Tried once with a real Cloudflare account, on 0.1.5-preview.3. Not tried: a server
without a public address, WebSockets and large uploads through the tunnel, a tunnel made by hand, and
the message about a lost tunnel.
:::

A tunnel connects your server to Cloudflare, so visitors need no open port on your side. It works on
Podnest's own server only.

## Set it up

1. At Cloudflare, make an API token with **Account, Cloudflare Tunnel: Edit**, and for your domain
   **Zone: Read** and **DNS: Edit**.
2. Keep Cloudflare's DNS page for your domain open.
3. In Podnest, choose **Domains**, then **Cloudflare Tunnel**, then **Set up tunnel**.

**If visitors reached your server directly before, its old DNS records are in the way.** After version
0.1.5-preview.4, the setup window names those addresses before you switch the tunnel on. Podnest never
changes the records. From the moment the tunnel connects, the dashboard and all sites
are away until you remove those records at Cloudflare. Podnest then adds its own, in our test within
14 seconds. Some DNS servers can remember for up to 30 minutes that a name was gone.

## Switch it off

If nobody can reach Podnest, run this on the server:

```sh
sudo podnest-admin tunnel-off
```

Podnest removes its own records and the tunnel at Cloudflare. Then add your old DNS records again.

## Good to know

- Use a domain such as `example.com` as the apps domain. Cloudflare's free certificate covers only one
  level, so `*.apps.example.com` needs a paid certificate.
- If the tunnel program stops, Podnest starts it again, in our test after about 25 seconds.
- If a tunnel that worked is lost, the server stays closed, unless you switch on **If the tunnel is
  lost, let visitors reach the server directly**. That shows the server's address to everyone.
- A new token that never connected opens the server after 2 minutes, so you are not locked out.
