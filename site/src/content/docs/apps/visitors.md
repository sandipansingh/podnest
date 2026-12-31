---
title: Visitors and requests
description: Count visitors and list requests, without a script on your site.
sidebar:
  order: 11
---

Open the app and choose **Visitors**, then switch it on. Each app has its own switch, and it is off
until you turn it on. It does not work for Compose projects yet.

Podnest counts visitors and keeps a list of requests on your server. It sets no cookies. What comes
after the `?` in an address is never kept.

## Know this

- Requests stay for 7 days, at most 100,000 of them. Visitor numbers stay for 90 days.
- The country of a visitor is only there for visits that come through Cloudflare.
- The web server writes the same shortened lines to its own log, up to 30 MB. On a quiet server that
  is months of lines, even after you switch visitors off.
- The same browser in the same `/24` network counts as one visitor.
- Parts of a path that look random are hidden, but a short token (under 16 characters) is not.
- Requests to the address of a single deploy are not logged.
