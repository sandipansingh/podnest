---
title: HTTPS certificates
description: Certificates that Podnest gets by itself, and your own.
sidebar:
  order: 3
---

Podnest gets a certificate for every address by itself and renews it. For that, the domain must lead
to your server and ports 80 and 443 must be open. If they cannot be open, see
[a server that the internet cannot reach](#a-server-that-the-internet-cannot-reach).

## One certificate for all apps

With a DNS account for your apps domain, Podnest gets one certificate for every address below it. A
new app then needs no certificate of its own, and a name that no app uses shows a 404 page over HTTPS.

1. At Cloudflare, make an API token for that one domain with **Zone, Zone: Read** and **Zone, DNS:
   Edit**. The template "Edit zone DNS" gives only the DNS part.
2. In Podnest, choose **Connections**, **New connection**, then **Cloudflare** under DNS. Paste the
   token and save. The connection must belong to the first team.
3. Podnest gets the certificate by itself within some minutes. It adds a DNS record for the check and
   removes it again.

An app's own domain, such as `shop.example.com`, still gets its own certificate. If your token has an
end date, make a new one before then, or the certificate cannot be renewed.

This was tried with a real Cloudflare account and Let's Encrypt, on 0.1.5-preview.3. A renewal was not
tried yet: the first one is due around 1 March 2027. Other DNS providers are experimental, as
they were not tried with a real account.

## A server that the internet cannot reach

At home or in a VPN, ports 80 and 443 are often closed to the internet. An app's own domain can then
get its certificate through a DNS account:

1. Under **Connections**, connect the DNS account that holds the domain. It must belong to your team.
2. Add the domain to the app and open **What to do**.
3. Choose **Get the certificate through** your account. Podnest adds a TXT record at
   `_acme-challenge` below the domain for each new certificate, and removes it after some minutes.

The domain's DNS may then lead to a private address of the server. Every certificate is listed
publicly, so others can see the name. This is **experimental**: it was tested with stand-ins for
Let's Encrypt and a DNS provider, not with real ones. The dashboard's own address cannot use it yet.

## When Let's Encrypt does not answer

From version 0.1.5-preview.10, Podnest can ask a second company, ZeroSSL, when Let's Encrypt fails, such
as at one of its limits. This is off by default, because ZeroSSL needs an email address. On the server:

1. Open `/opt/podnest/.env` and add the line `PODNEST_CERTIFICATE_EMAIL=you@example.com`.
2. Run `sudo podnest-admin start`. The dashboard is away for some seconds. Your sites keep running.

Both companies then get that address. If your domain has CAA records, one more must allow
`sectigo.com`, which ZeroSSL uses. The one certificate for all apps, above, still comes only from
Let's Encrypt. This is **experimental**: it was not tried with the real ZeroSSL.

## Hetzner and Hostinger

From version 0.1.5-preview.6 you can connect these under DNS too. Both are **experimental**: neither
was tried with a real account.

- **Hetzner:** make a read and write token in the Cloud Console project that holds your zones. Tokens
  of the old DNS Console do not work.
- **Hostinger:** make a token in hPanel under **Account**, **API**. It only works for domains that are
  registered at Hostinger. **The token can do everything in your account, also buy things.** Podnest
  only reads your domains and changes single DNS records. If a record is switched off in hPanel,
  Podnest cannot change records of the same name and type, because Hostinger would switch it on.

## Messages about domains

From version 0.1.5-preview.6, Podnest [tells your team](/docs/integrations/notifications/) when:

- a certificate of your own ends in 14 days, and again in 3 days,
- a domain has no certificate an hour after it went live, or its DNS has not led to your server for
  an hour,
- it cannot renew a certificate that it got itself, 14 days before the end. Often port 80 or 443 is
  closed.

After version 0.1.5-preview.6, the first team also hears when Podnest's own certificates get no new
one: for the dashboard, for the apps domain, or for apps on its addresses. Before that, these are not
covered.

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
