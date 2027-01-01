---
title: Ports, config files and Docker options
description: For apps that need more than a web address, a file or a special setting.
sidebar:
  order: 5
---

:::caution
Experimental, from version 0.1.5-preview.3. Most apps need nothing on this page.
:::

## Open a port

A website needs no port: its domain leads to it. A game or a mail server does.

1. Open the app's **Settings** and find **Ports**.
2. Choose **Add port**. Give the port in the app, the port on the server, and TCP or UDP.
3. Under **Open to**, choose **Everyone**, **Only this server** or **One address**.
4. Choose **Save ports** and confirm.

**Everyone on the internet can reach a port that is open to everyone.** It goes past the server's firewall, the login
page and the IP rules, and Podnest does not encrypt it.

A port that is open to **Only this server** answers at `127.0.0.1` on the server and nowhere else. Use
it for an admin page or a database tool. From your own computer, go through SSH:

```sh
ssh -L 9000:127.0.0.1:9000 you@your-server
```

While that runs, `localhost:9000` on your computer leads to port 9000 of the server. Everyone who can
sign in to the server over SSH can do the same. Other apps cannot reach the port this way.

### Open it only in a VPN

This comes with the first version after 0.1.5-preview.7.

If the server is in a VPN such as Tailscale or WireGuard, choose **One address** and write the address
that the server has there. `tailscale ip -4` on the server shows it for Tailscale. The port then
answers only at that address.

- While the server does not have the address, the app runs without its ports and the page says why.
  Podnest looks again every minute, so a VPN that starts late is no problem.
- A public address of the server is open to everyone. Some cloud providers, such as AWS, also send
  visitors of the public address to a private one. Check it from outside.
- This is no password. A computer in the same local network as the server can find a way to the
  address, and everyone in the VPN can use the port unless the VPN has rules against it.
- An app with such a port cannot move to another server, because that one has another address.

### Know this about ports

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
