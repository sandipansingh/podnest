---
title: A company's own certificate authority
description: Let Podnest trust a GitLab, S3 or mail server whose certificate comes from your company.
sidebar:
  order: 6
---

From version 0.1.5-preview.11. Inside a company, servers often have a certificate that only the company's own
computers trust. Podnest then refuses them with a message such as `UnknownIssuer`. Give it the certificate
of your authority, as a PEM file that begins with `-----BEGIN CERTIFICATE-----`:

```sh
sudo podnest-admin trust /path/to/authority.pem
```

The dashboard is away for some seconds. Your sites keep running.

- It holds for everything that Podnest asks itself: Git servers, places for backups, secret stores,
  sign-in with your company, mail, and images that builds start from.
- The public authorities still count. They stay up to date with each update of Podnest.
- Several authorities go into one file. A new file replaces the one from before.
- Only certificates are taken. If the file also holds a private key, that stays out.
- It stays through updates and going back.

To take it away again:

```sh
sudo podnest-admin trust --remove
```

## What it does not cover

- **Images that Docker downloads**, for example from your own registry. Docker looks in
  `/etc/docker/certs.d/<registry>/ca.crt` on each server.
- **Your apps.** They bring their own list. Mount the file into the app, or add it to its image.
- **A new server after a loss.** Run the command there again.
