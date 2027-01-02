---
title: Server requirements
description: What a server needs to run Podnest.
---

| | Needed |
|---|---|
| System | Ubuntu 22.04, 24.04 or 26.04, or Debian 12 or 13 |
| Processor | x86-64 or ARM64 |
| Memory | At least 1 GB. 4 GB is recommended for building apps on the server |
| Disk | At least 5 GB free for the installer. Images and builds need more |
| Ports | 80 and 443 free and open to the internet |
| Domains | One for the dashboard and another for your apps |
| Docker | Version 28 or newer. The installer adds it if it is missing |

So far Podnest was tried on a real server only with Ubuntu 24.04. The other systems passed an install test
in containers or on GitHub's machines. Ubuntu 26.04 and Debian 13 need version 0.1.5-preview.11 or newer.

A heavy app or database still needs the memory it needs.

Next: [install Podnest](/docs/get-started/install/).
