---
title: Monitoring and alerts
description: Usage, uptime checks and messages to your team.
sidebar:
  order: 3
---

Podnest watches for lost servers and full disks all the time. Uptime checks and usage numbers are
off until you switch them on, to keep the server light: choose **Servers**, then **Alerts**, and
switch **Site checks and usage** on under **What is checked**.

- **Usage of an app:** open it and choose **Usage** to see processor and memory: the last value and
  the highest of the last hour. There are no graphs for apps yet. The same tab can
  [count disk space](/docs/apps/disk-space/).
- **Usage of a server:** open it under **Servers** to see graphs.
- **Alerts:** under **Servers**, then **Alerts**, see what is wrong now and earlier.
- **Status pages:** show your visitors [which apps work](/docs/servers/status-pages/).
- **Where alerts go:** choose **Add a place**, such as a team chat, and what it gets: a site that is
  down, an app that keeps crashing, a failed backup, a deploy that failed or went back by itself, a failed step back to an earlier deploy, a server
  that does not answer, a full disk or a lost tunnel. See the integrations pages for each kind.
- **Prometheus:** switch it on under **Settings**, then **General**, and read `/api/v1/metrics` with an API key.
