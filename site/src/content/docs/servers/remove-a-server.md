---
title: Remove a server
description: Take a server out of Podnest, and take Podnest off the server.
sidebar:
  order: 2
---

Open the server, choose **Settings**, then **Remove server**. First move or delete what runs there,
also in the bin. Podnest then forgets the server, and nothing on it is touched. If you rent it, you
still pay for it.

If the server no longer answers, you can remove it all the same. What moved away from it lately then
stays on it.

## Take Podnest off the server

Podnest's own parts stay on the server: the program that receives visitors on the ports 80 and 443,
and a firewall for apps. Take them away before you use the server for something else, or add it to
another Podnest.

Do this only after the server was removed, and **never on the server where Podnest itself is
installed**. That one has its own [uninstall](/docs/operate/uninstall/).

Sign in to the server as root. First look whether something that Podnest started is still there:

```sh
docker ps -a --filter label=dev.podnest.managed
docker volume ls --filter label=dev.podnest.managed
```

If a list is not empty, those are old versions of apps, or copies of their data. Keep what you still
need. Then remove Podnest's parts:

```sh
docker rm -f podnest-caddy
docker network rm podnest
/usr/local/lib/podnest/podnest-firewall remove
rm -rf /usr/local/lib/podnest /var/lib/podnest/caddy /run/podnest-gate /run/caddy
```

This also deletes the certificates of the websites that were there. Docker, your volumes and all
other programs stay.

Last, take away the key with which Podnest signed in. Open `~/.ssh/authorized_keys` of the user that
Podnest used, and delete the line that ends with `podnest`. If you gave Podnest a key of your own,
delete that one only if nothing else uses it.
