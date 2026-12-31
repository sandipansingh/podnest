---
title: Monitoring and alerts
description: Usage, uptime checks and messages to your team.
sidebar:
  order: 3
---

Podnest watches for lost servers and full disks all the time. Uptime checks and usage numbers are
off until you switch them on, to keep the server light: choose **Servers**, then **Alerts**, and
switch **Site checks and usage** on under **What is checked**.

- **Usage:** open an app and choose **Usage** to see processor, memory and network. Numbers are kept
  for 30 days.
- **Alerts:** under **Servers**, then **Alerts**, see what is wrong now and earlier.
- **Where alerts go:** choose **Add a place**, such as a team chat, and what it gets: a site that is
  down, an app that keeps crashing, a failed backup, a failed step back to an earlier deploy, a server
  that does not answer, a full disk or a lost tunnel. See the integrations pages for each kind.
- **Prometheus:** switch it on under **Settings**, then **General**, and read `/api/v1/metrics` with an API key.
