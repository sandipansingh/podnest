---
title: Programs outside Podnest
description: Give a program on another machine in your network a domain with HTTPS.
sidebar:
  order: 6
---

A home server often has neighbours: Home Assistant on a small computer, a NAS, a printer. Podnest
can give each of them a domain with HTTPS, although it does not run them.

Only an Owner of the first team can do this, because it lets visitors into the server's own network.

1. Point the domain at your server with an `A` record, such as `home.example.com`.
2. Open **Settings**, then **Other programs**, and choose **Add a program**.
3. Enter the domain, and the IP address and port of the program, such as `192.168.1.20` and `8123`.

Visitors get in as soon as the domain leads to your server. Podnest gets the certificate by itself.

## Who gets in

At first, only people of the first team get in, after they sign in to Podnest. Switch that off if the
program has a password of its own and a phone app needs the address. Then everyone on the internet can
open it.

## What is not possible

- An address of the server that Podnest runs on, of its containers, or of your other Podnest servers.
  So a program that runs beside Podnest on the same server cannot get a domain this way.
- The addresses where a cloud hands out a server's keys, and the ports of Docker.
- A name instead of an IP address, because a name can lead somewhere else later.
- IPv6 addresses, and names below your apps domain.

With HTTPS between Podnest and the program, Podnest does not check the program's certificate. The program
is asked for your domain, as with HTTP. Passwords,
IP rules and own pages from [site rules](/docs/domains/site-rules/) belong to apps and do not work here.
Some programs also have to be told that they are behind a proxy. Home Assistant calls that
`trusted_proxies`.
