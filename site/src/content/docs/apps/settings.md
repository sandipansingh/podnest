---
title: App settings and podnest.toml
description: The settings of an app, and keeping them in your repository.
sidebar:
  order: 3
---

Open an app and choose **Settings**. The next deploy uses what you save.

| Setting | Meaning |
|---|---|
| **Start command** | Empty means the one that the build finds |
| **Command before going live** | Runs once in each new version, such as database migrations. If it fails, the old version stays |
| **Port** | Also given to the app as `PORT`. Empty means the variable `PORT`, then the image's port, then 8080 |
| **Health check path** | A new version goes live when this answers without a server error. The default is `/` |
| **Seconds to wait for the health check** | The default is 60 |
| **The app speaks gRPC** | For an app that speaks HTTP/2 without TLS. See [gRPC](#grpc). Off by default |
| **Memory in MB** | The default is 512. An app that uses more is restarted |
| **Processor cores** | Such as `0.5`. Empty means no limit |

## gRPC

A gRPC server speaks HTTP/2, and Podnest speaks HTTP/1.1 with apps unless you say otherwise. Tick **The app speaks gRPC**
in the app's settings and deploy it. Then:

- Clients connect with TLS to the app's address on port 443, such as `grpcurl shop.apps.example.com:443 list`. Calls that
  send and receive for a long time work too.
- The app listens on its port without TLS. Podnest brings the certificate.
- A new version goes live when it speaks HTTP/2. The health check path is not used.

A normal website does not work on the same port. If your server also has a web page or metrics on a second port, give that
port a domain of its own. It is asked in HTTP/1.1, as before.

These do not work together with gRPC: several copies, several servers, the addresses of single deploys, and a Cloudflare
Tunnel. With the login gate, gRPC clients do not get in, because they cannot sign in like a browser.

## podnest.toml

You can keep settings in a file `podnest.toml` in the app's folder. They count before the saved
ones, for that deploy only, and a rollback keeps them.

```toml
port = 3000
health_path = "/healthz"
before_live_command = "npm run migrate"
```

The file may set `build`, `install_command`, `build_command`, `output_dir`, `start_command`, `before_live_command`, `port`, `health_path`,
`health_timeout_seconds`, `memory_mb` and `cpu_milli` (1000 is one core). It cannot raise memory or
cores above what is saved in Podnest, and it cannot set env vars.

Everyone who can push to the repository can change this file.
