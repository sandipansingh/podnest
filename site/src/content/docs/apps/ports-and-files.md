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

### A network disk (NFS or SMB)

Files on a NAS or another server reach an app the same way: connect the disk to the server, then give
the folder to the app. Sign in to the server that runs the app, as root.

1. Install what the server needs: `apt install nfs-common` for NFS, or `apt install cifs-utils` for
   SMB (a Windows or Samba share).
2. Make an empty folder, and protect it. Then nothing can be written into it while the disk is away:

   ```sh
   mkdir -p /mnt/films
   chattr +i /mnt/films
   ```

3. Add one line to `/etc/fstab`. For NFS:

   ```
   10.0.0.5:/films /mnt/films nfs _netdev,nofail,x-systemd.before=docker.service,x-systemd.mount-timeout=30 0 0
   ```

   For SMB, write `username=…` and `password=…` on two lines in `/root/films.login`, run
   `chmod 600 /root/films.login`, and add:

   ```
   //10.0.0.5/films /mnt/films cifs credentials=/root/films.login,uid=1000,gid=1000,_netdev,nofail,x-systemd.before=docker.service,x-systemd.mount-timeout=30 0 0
   ```

   `uid` and `gid` are the user of your app. For NFS, the other server decides who may write.
4. Run `systemctl daemon-reload`, then `mount /mnt/films`, and look with `ls /mnt/films`.
5. In Podnest, choose **Add folder of the server**, write `/mnt/films`, and restart the app.

`x-systemd.before=docker.service` connects the disk before the apps start, also after a restart of the
server. With `nofail`, the server still starts if the disk is away.

- If the disk was away when the app started, connect it and **restart the app**. Until then the app
  sees an empty folder.
- If the disk goes away later, an app that reads from it can hang until it is back.
- Keep the files of databases, also SQLite, off a network disk. They can be damaged.
- Podnest does not back up these files.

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
