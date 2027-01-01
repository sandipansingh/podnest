---
title: Server requirements
description: What a server needs to run Podnest.
---

| | Needed |
|---|---|
| System | Ubuntu 22.04, Ubuntu 24.04 or Debian 12 |
| Processor | x86-64 or ARM64 |
| Memory | At least 1 GB. 4 GB is recommended for building apps on the server |
| Disk | At least 5 GB free for the installer. Images and builds need more |
| Ports | 80 and 443 free and open to the internet |
| Domains | One for the dashboard and another for your apps |
| Docker | Version 28 or newer. The installer adds it if it is missing |

So far Podnest was tried on Ubuntu 24.04. Ubuntu 22.04 and Debian 12 are not tested on a real
server yet. The next preview adds Ubuntu 26.04 and Debian 13. The newest one still refuses them.

A heavy app or database still needs the memory it needs.

Next: [install Podnest](/docs/get-started/install/).
