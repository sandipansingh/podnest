---
title: Passwords, IP rules and own pages
description: Guard an app, add headers, or show a maintenance page.
sidebar:
  order: 4
---

Open the app and choose **Site rules**. The rules cover all addresses of the app.

- **Maintenance:** visitors see a maintenance page instead of the app.
- **Password:** at least 8 characters. Use a long one, because Podnest does not limit how often
  somebody can try.
- **IP addresses:** **Only let in** or **Keep out**, one address or range per line, such as
  `203.0.113.0/24`.
- **Headers:** added to every answer. A header on a domain wins over one here.
- **Own pages:** your HTML for errors and maintenance, up to 64 KB. Programs still get what the app
  answers.

**IPv6:** Podnest cannot tell IPv6 visitors apart yet, so an app with IP rules refuses all of them.
If a service such as Cloudflare passes visitors on, Podnest may see its address instead.
