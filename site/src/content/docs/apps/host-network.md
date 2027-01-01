---
title: The server's own network
description: Let an app use the host network, for finding devices at home or for very many ports.
sidebar:
  order: 13
---

:::caution
Experimental, and off for every app. Most apps never need this. To open a port, use
[Ports](/docs/apps/ports-and-files/) instead.
:::

Each app is in a network of its environment, apart from the server. Some apps cannot work like that:
Home Assistant looks for devices in your home, and others need thousands of ports. Such an app can use
the server's own network. Docker calls this the host network.

## What you give away

- **The app reaches everything that the server reaches:** the apps and databases of all teams, and
  programs that listen only on `127.0.0.1`. Podnest's rules for the network of apps do not hold for it.
- **Everyone who can deploy the app, push to its repository or change its env vars can use that too.**
- Every port that the app opens is open on the server, without HTTPS, a login page or IP rules. Only a
  firewall can close it: that of your provider, or the one under [Server safety](/docs/servers/safety/).

## Switch it on

You need the permission **Servers: use its network in apps**. The Owner of the first team has it, and
can give it to a role. Only apps of the first team, on its own servers, can use the network.

1. Open the app's **Settings**. Set **Who can open it** to **Nobody, it works in the background**, and
   switch on **Stop the old version first**. Save.
2. Under **The server's own network**, choose **Switch on**. Read the warning and confirm.
3. Deploy the app. Then open it at the address of the server and the app's own port, such as
   `http://192.168.1.10:8123`.

If the firewall under **Server safety** is on, add the app's port there.

## What is different

- The app has no address and no domain of Podnest.
- It and the other apps of its environment do not find each other by name. Use an address and a port.
- A new version goes live when it keeps running for 10 seconds. Podnest does not ask its page.
- Each new version makes a short pause, because two versions cannot have the same port. If the new one
  does not run, the old one starts again.
- It runs as one copy on one server, and cannot move to another.
- It cannot open ports below 1024, so it never takes those of your websites or of SSH.
- Versions from before you switched it on do not get it, also if you go back to one.

From then on, whoever changes the app's settings or opens a terminal in it needs the same permission.
**Switch off** works for everyone who may change the app, and the app restarts at once.

Previews, Compose projects, one-click services and databases cannot use the server's network.

## With the API

```sh
curl -X PUT https://deploy.example.com/api/v1/services/APP-ID/host-network \
  -H "Authorization: Bearer $PODNEST_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"on": true}'
```

`APP-ID` is the last part of the address of the app's page, and starts with `svc_`.
