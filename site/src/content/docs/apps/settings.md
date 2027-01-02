---
title: App settings and podnest.toml
description: The settings of an app, and keeping them in your repository.
sidebar:
  order: 3
---

Open an app and choose **Settings**. The next deploy uses what you save.

| Setting | Meaning |
|---|---|
| **Start command** | Empty means the one that the build finds. See [Stopping well](#stopping-well) |
| **Arguments for the image's own program** | Instead of a start command, such as `tunnel run` for an image that has no shell. Env vars such as `$PORT` are not replaced here |
| **Command before going live** | Runs once in each new version, such as database migrations. If it fails, the old version stays. After 60 minutes it is stopped, or after the limit you set, up to 1440 minutes |
| **Command after going live** | Runs once inside each new version after visitors see it, such as to fill a cache. If it fails, the version stays live and the deploy says why. It does not run when you go back, and it needs `/bin/sh` in the image. After an hour it is stopped |
| **Port** | Also given to the app as `PORT`. Empty means the variable `PORT`, then the image's port, then 8080 |
| **Health check path** | A new version goes live when this answers without a server error. The default is `/` |
| **Seconds to wait for the health check** | The default is 60 |
| **The app speaks only HTTPS inside** | For a program that refuses plain HTTP at its port. Podnest then asks it over HTTPS and does not check its own certificate. Off by default, and only for an app with one copy. It counts from the next deploy. A domain that leads to another port of the app uses plain HTTP |
| **The app speaks gRPC** | For an app that speaks HTTP/2 without TLS. See [gRPC](#grpc). Off by default |
| **Memory in MB** | The default is 512. An app that uses more is restarted |
| **Processor cores** | Such as `0.5`. Empty means no limit |

## Stopping well

When an app stops, such as for a new version, Podnest sends it the signal `SIGTERM` and waits 10
seconds, or as long as you set. An app that listens for it can finish its requests and jobs first.

A start command such as `node server.js` or `cd app && node server.js` gets the signal by itself. If
you write more than that, for example with `;` or `|`, or load a file with `. ./env`, write `exec`
before the last program:

```sh
./prepare.sh; exec node server.js
```

`npm start` and similar tools do not always pass the signal on. Starting the program directly is safer.

A [config file](/docs/apps/ports-and-files/) that begins with `#!` can be the start command.

## gRPC

A gRPC server speaks HTTP/2, and Podnest speaks HTTP/1.1 with apps unless you say otherwise. Tick **The app speaks gRPC**
in the app's settings and deploy it. Then:

- Clients connect with TLS to the app's address on port 443, such as `grpcurl shop.apps.example.com:443 list`. Calls that
  send and receive for a long time work too.
- The app listens on its port without TLS. Podnest brings the certificate.
- A new version goes live when it speaks HTTP/2. The health check path is not used.

A normal website does not work on the same port. If your server also has a web page or metrics on a second port, give that
port a domain of its own. It is asked in HTTP/1.1, as before.

These do not work together with gRPC: HTTPS inside, several copies, several servers, the addresses of single deploys, and a Cloudflare
Tunnel. With the login gate, gRPC clients do not get in, because they cannot sign in like a browser.

## podnest.toml

You can keep settings in a file `podnest.toml` in the app's folder. They count before the saved
ones, for that deploy only, and a rollback keeps them.

```toml
port = 3000
health_path = "/healthz"
before_live_command = "npm run migrate"
```

The file may set `build`, `install_command`, `build_command`, `output_dir`, `start_command`, `before_live_command`, `after_live_command`, `port`, `health_path`,
`health_timeout_seconds`, `memory_mb` and `cpu_milli` (1000 is one core). It cannot raise memory or
cores above what is saved in Podnest, and it cannot set env vars.

Everyone who can push to the repository can change this file.
