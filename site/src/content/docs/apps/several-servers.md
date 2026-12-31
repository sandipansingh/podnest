---
title: One app on several servers
description: Run copies of an app on more servers and share the visitors between them.
sidebar:
  order: 15
---

:::caution
**Experimental**, from version 0.1.5-preview.2. Tried with three Dockers on one machine, not with
real servers in different places.
:::

To run several copies on one server, see [copies of an app](/docs/apps/copies/).

## Add a server

1. [Add the server](/docs/servers/add-a-server/) to Podnest first.
2. Open the app and choose **Servers**, then **Add server**.
3. Pick the server and confirm.

The app's **main server** builds it, receives all visitors and passes some on to the other copies over
HTTPS. So port **443** of each other server must be open to the main server. You can add up to 10.

## Know this first

- **If the main server is lost, the app is offline.** This shares load. It does not protect you from
  losing the main server.
- If another server is lost, new visitors avoid it after about 2 to 5 seconds. Requests that already
  wait there hang.
- Each copy has its own memory and files, and does background work itself.
- A copy cannot reach other services of the environment by name.
- Logs and the terminal show only the main server's copy.
- Not for apps with volumes, databases or Compose projects. An app with copies cannot move.
