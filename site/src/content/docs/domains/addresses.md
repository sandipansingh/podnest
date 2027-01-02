---
title: Addresses from Podnest
description: The address every app gets, and the login gate that can close it.
sidebar:
  order: 2
---

Each app gets the address `https://<name>.<your apps domain>`. It always shows the live deploy,
without any setup, because of the `*` record you added when you installed Podnest.
An app on [another server](/docs/servers/add-a-server/) has no such address. Give it
[a domain of its own](/docs/domains/own-domain/).

## Close an address to the public

Everyone who knows an address can open the app. To let in only people who can see the app in
Podnest, open the app, choose **Domains**, and choose **Switch the gate on**, then **Switch on**. The
gate covers all addresses of the app, also your own domains. Visitors then have to sign in to Podnest,
and other programs that call the app are refused.

A WebSocket that was open before you switched the gate on can stay open for up to 1 hour.
