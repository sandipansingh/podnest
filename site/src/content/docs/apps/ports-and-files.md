---
title: Ports, config files and Docker options
description: For apps that need more than a web address, a file or a special setting.
sidebar:
  order: 5
---

:::caution
Experimental, and newer than 0.1.5-preview.2. Most apps need nothing on this page.
:::

## Open a port

A website needs no port: its domain leads to it. A game or a mail server does.

1. Open the app's **Settings** and find **Ports**.
2. Choose **Add port**. Give the port in the app, the port on the server, and TCP or UDP.
3. Choose **Save ports** and confirm.

**Everyone on the internet can reach an open port.** It goes past the server's firewall, the login
page and the IP rules, and Podnest does not encrypt it.

- Only the live version has the ports, so each new version makes a short pause.
- If another program has the port, the app runs without it, and the page says why.
- An app can take a port that a stopped Compose project uses. That project then cannot start.
- If SSH of Podnest's own server listens on another port than 22, Podnest does not know that port.

## Add a config file

Open the app's **Volumes**. Under **More**, choose **Add config file**, then give it a name, the whole
path in the app and its text.

The app can only read the file. A change counts from the next deploy or restart. A file holds at most
256 KB and is saved encrypted. A password in it is not hidden if the app prints it to its log.

## Use a folder of the server

Only an owner of the install can do this. Under **More**, choose **Add folder of the server**. The
folder must exist already. Tick **The app can change the files** only if it has to write there.

**Everyone who can deploy the app, go back, push to its repository or change its env vars can use the
folder.** An app with a server folder cannot move to another server.

## Docker options

In the app's **Settings**, choose **Show options** under **Docker options**. There you can set the
user, the working folder, the stop signal, shared memory, limits, kernel settings of the network,
more host names and a read-only file system.

The list is short on purpose. An app never gets a privileged container, the host's network, devices or
the Docker socket.
