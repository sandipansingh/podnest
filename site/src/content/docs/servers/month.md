---
title: Month on one page
description: What happened in a project in the last 30 days, to print or send to a customer.
sidebar:
  order: 7
---

One page tells how a project did in the last 30 days: uptime, outages, new versions, backups and
visitors. It is made for people who look after apps for somebody else.

It comes after version 0.1.5-preview.8, and is **experimental**.

Choose **Settings**, then **Month on one page**, then the project. **Print** opens the print window of
your browser, where you can also save the page as a PDF.

## Know this

- It is always about the last 30 days until now. Uptime checks are not kept for longer, so there is no
  older month. Save the PDF if you want to keep it.
- Uptime needs [site checks](/docs/servers/monitoring/), and visitors need
  [their own switch](/docs/apps/visitors/). Without them the page says **Not measured** and
  **Not counted**.
- Visitors are counted once a day. Somebody who comes on three days counts three times.
- A deleted app is not on the page.
- The page is not public, and Podnest does not send it. To show visitors how an app is now, use a
  [status page](/docs/servers/status-pages/).
