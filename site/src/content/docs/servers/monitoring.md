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

## Memory and processor alerts

After version 0.1.5-preview.5, with **Site checks and usage** on, Podnest sends a message when a server, app or
database uses 90% of its memory for 10 minutes, or of its processor time for 30 minutes. It sends one
more when it is below 80% again. The same message comes at most once an hour.

An app is measured against its own limit. One without a processor limit is only seen as part of its
server. Compose projects and one-click services are not covered.

## The web server

From version 0.1.5-preview.5, if Caddy, which receives all visitors, was stopped on a server, Podnest starts it
again within about a minute and tells the team. If another program holds port 80 or 443, the message
names the port, and Podnest tries again with longer pauses.

To keep it stopped on purpose:

```sh
docker update --restart no podnest-caddy
docker stop podnest-caddy
```

To start it again:

```sh
docker update --restart unless-stopped podnest-caddy
docker start podnest-caddy
```
