---
title: HTTPS certificates
description: Certificates that Podnest gets by itself, and your own.
sidebar:
  order: 3
---

Podnest gets a certificate for every address by itself and renews it. For that, the domain must lead
to your server and ports 80 and 443 must be open.

You can upload a certificate of your own for your team and choose it for a domain. Podnest gets its
own certificate 3 hours before yours ends. A certificate that also names another team's site is not
used for it.

Certificates from Let's Encrypt were tried on a real domain: for Podnest's own address, for app
addresses and for an app's own domain. Your own uploaded certificates were not tried there, so treat
them as experimental.

Behind Cloudflare's proxy, read [the limits there](/docs/domains/own-domain/).
