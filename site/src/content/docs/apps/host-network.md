---
title: The server's own network
description: Let an app use the host network, for finding devices at home or for very many ports.
sidebar:
  order: 13
---

:::caution
New in version 0.1.5-preview.13. Experimental, and off for every app. Most apps never need this. To open a port, use
[Ports](/docs/apps/ports-and-files/) instead.
:::

Each app is in a network of its environment, apart from the server. Some apps cannot work like that:
Home Assistant looks for devices in your home, and others need thousands of ports. Such an app can use
the server's own network. Docker calls this the host network.

## What you give away

- **The app reaches everything that the server reaches:** the apps and databases of all teams, and
  programs that listen only on `127.0.0.1`. Podnest's rules for the network of apps do not hold for it.
- **Everyone who can deploy the app, push to its repository, change its env vars or use its deploy
  hooks can use that too.** Its saved jobs run there as well.
- Every port that the app opens is open on the server, without HTTPS, a login page or IP rules. Only a
  firewall can close it: that of your provider, or the one under [Server safety](/docs/servers/safety/).

## Switch it on

Only apps of the first team, on its own servers, can use the network. These people can switch it on:

- Every **Owner** of the first team. The built-in roles Admin and Member cannot.
- Everyone in the first team with a role of your own that has **Servers: use its network in apps**. Its
  name in the API is `servers.host_network`.

Every other right over the servers (`servers.*` in the API) is not enough. So an update gives this
permission to nobody: an Owner has to tick it.

A role or an API key that may do everything has the permission, and so has a key that was given it by
its name. With the key of an AI app, a person with the permission has to approve it first.

Somebody with the permission who may also manage members, invites or roles can give it to others. If a
company login or a group of your company's directory gives such a role, everyone in it has the
permission.

1. Open the app's **Settings**. Set **Who can open it** to **Nobody, it works in the background**, and
   switch on **Stop the old version first**. Save.
2. Under **The server's own network**, choose **Switch on**. Read the warning and confirm.
3. Deploy the app. Then open it at the address of the server and the app's own port, such as
   `http://192.168.1.10:8123`.

If the firewall under **Server safety** is on, add the app's port there.

## What is different

- The app has no address and no domain of Podnest, so it gets no HTTPS from it. A domain for
  [another program](/docs/domains/other-programs/) does not help: it never leads to a server of
  Podnest, because the apps of all teams run there.
- It and the other apps of its environment do not find each other by name. Use an address and a port.
- A new version goes live when it keeps running for 10 seconds. Podnest does not ask its page.
- Each new version makes a short pause, because two versions cannot have the same port. If the new one
  does not run, the old one starts again.
- It runs as one copy on one server, and cannot move to another.
- It cannot open ports below 1024, so it never takes those of your websites or of SSH.
- Versions from before you switched it on do not get it, also if you go back to one.

From then on, whoever changes the app's settings or opens a terminal in it needs the same permission.
**Switch off** works for everyone who may change the app. The app restarts at once, and commands that
run in a copy of it end. The permission is needed until Podnest has checked that nothing of the app is
left in the server's network, which can take a minute.

Before you go back to an older version of Podnest, switch it off first. Versions up to
0.1.5-preview.12 do not know this setting.

Previews, Compose projects, one-click services and databases cannot use the server's network.

## With the API

```sh
curl -X PUT https://deploy.example.com/api/v1/services/APP-ID/host-network \
  -H "Authorization: Bearer $PODNEST_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"on": true}'
```

`APP-ID` is the last part of the address of the app's page, and starts with `svc_`.
