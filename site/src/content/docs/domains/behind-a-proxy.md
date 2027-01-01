---
title: Behind another web server or CDN
description: Let nginx, a load balancer or a CDN stand in front of Podnest, and still see who visits.
sidebar:
  order: 6
---

From version 0.1.5-preview.10. Without this setting, all visitors that come through another web server seem
to have its address, in IP rules, in request logs and in your apps. If it also speaks HTTPS with them
and plain HTTP with Podnest, they are led in a circle.

Cloudflare needs none of this. Podnest already knows its addresses.

## Set it up

1. On the server with Podnest, open `/opt/podnest/.env` and add the addresses of what stands in front,
   with a comma between them:

   ```
   PODNEST_PROXIES=203.0.113.7,198.51.100.0/24
   ```

2. Run `sudo podnest-admin start`. The dashboard is away for some seconds. Your sites keep running.
3. Let the other web server send the name that the visitor asked for (`Host`), the visitor's address
   (`X-Forwarded-For`), and whether the visitor came with HTTPS (`X-Forwarded-Proto`).

For nginx that is:

```nginx
location / {
    proxy_pass http://10.0.0.5;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
}
```

Plain HTTP between the two is only safe in a private network. Over the internet, let the other web server
use HTTPS and port 443 of Podnest.

## Good to know

- **List only addresses that are yours alone, or your CDN's.** Whoever sends from a listed address can
  say that they are somebody else. Podnest refuses ranges wider than `/8`, or `/16` for IPv6.
- Docker's own networks on the server never count, also if a range on your list holds them.
- **Do not list a load balancer that only passes TCP on.** It does not change `X-Forwarded-For`, so
  visitors could write any address there.
- Everybody else is treated as before: what they write into these headers does not count.
- If there are two of them in a row, list both. The last address that is not on the list is the visitor.
- It is for Podnest's own server only, and does nothing while a
  [Cloudflare Tunnel](/docs/domains/cloudflare-tunnel/) is on.
- Podnest still gets its own certificates. For that, the other web server must pass on
  `/.well-known/acme-challenge/` too.
- The other web server must run on another machine. Podnest itself still needs the ports 80 and 443 of its
  server. Other ports are planned.

This is **experimental**: it was tested with a stand-in for the other web server, not with a real nginx
or CDN.
