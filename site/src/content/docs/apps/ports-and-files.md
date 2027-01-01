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
3. Under **Open to**, choose **Everyone** or **Only this server**.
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

**Seconds to stop** is how long the app has to end well, 10 if it is empty. A queue worker that needs 15
minutes for one task gets them with `900`, and the most is an hour (`3600`):

- The new version runs at once. The old one gets its stop signal, finishes its task and ends.
- Both use memory meanwhile. Three old versions at most get more than a minute, and only if they fit
  in the memory and processor limits of the team, project and environment.
- With a volume, both versions can write to the same files for that long.
- If you go back to a version that is still ending, it is cut off and starts anew.
- A minute is the most when you stop the app, when it has open ports on the server, when a backup
  needs its files, and for its copies on other servers.

The list is short on purpose. An app never gets a privileged container, the host's network, devices or
the Docker socket.
