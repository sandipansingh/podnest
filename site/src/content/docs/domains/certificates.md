---
title: HTTPS certificates
description: Certificates that Podnest gets by itself, and your own.
sidebar:
  order: 3
---

Podnest gets a certificate for every address by itself and renews it. For that, the domain must lead
to your server and ports 80 and 443 must be open.

## A certificate of your own

Add your own only if you need a certain one, for example from your company.

1. Open the app and choose **Site rules**.
2. Under **Own certificates**, choose **Add certificate**. Paste the certificate and its private key, and choose **Save certificate**.
3. Choose it for a domain in **Certificate of** that domain.

The certificate belongs to your team. One that also names the dashboard's address can only be added by
someone who may change Podnest's settings. A certificate that also names another team's site is not
used for it. Podnest gets its own certificate 3 hours before yours ends.

Certificates from Let's Encrypt were tried on a real domain: for Podnest's own address, for app
addresses and for an app's own domain. Your own uploaded certificates were not tried there, so treat
them as experimental.

Behind Cloudflare's proxy, read [the limits there](/docs/domains/own-domain/).
