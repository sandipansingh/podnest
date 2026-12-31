---
title: Your own domain
description: Point a domain you own at an app, with HTTPS.
sidebar:
  order: 1
---

Every app already has an address under your apps domain. You can add domains of your own too.

## Add a domain

1. Open the app and choose **Domains**.
2. Choose **Add domain**, type the domain, such as `shop.example.org`, and choose **Add domain**.
3. The next window shows the DNS record to set. Add it where you manage the domain.

![A new domain that waits for its DNS record, with a What to do button](../../../assets/docs/domains.png)

The domain shows **Waiting for DNS** until the record works. **What to do** shows the record again. Podnest checks again by itself, then
gets a certificate for HTTPS. A new record often works after a few minutes. A changed one can take
up to two days until everyone sees it. In a test, a new domain was live about 15 seconds after its
record was added.

### Let Podnest create the record

If a [DNS account](/docs/domains/certificates/) that you connected manages the domain, Podnest offers
to create the record. It shows the exact record first and does nothing until you choose **Create the
record at** your account. It never changes a record that is already there, and it removes only what
it created. This is experimental, from version 0.1.5-preview.3, and was not tried with a real account.

## Send visitors to another domain

When you add a domain, choose **are led to another domain** and type where they should go. The rest
of the address stays the same. Use this to lead `www.shop.example.org` to `shop.example.org`.

## Path, port and headers

Open an added domain to change:

- **Path:** the part of the domain that this app answers. `/` means the whole domain.
- **Port of the app:** if this domain needs another port than the app's setting.
- **Headers:** added to every answer, one on each line, such as `X-Frame-Options: DENY`.

## Behind Cloudflare's proxy

An app works behind Cloudflare's proxy, without a redirect loop. Set the record to "DNS only" until
the domain is live, then switch the proxy on. Know this:

- The first visitors can see Cloudflare's error 525 for about half a minute, until Podnest has its
  certificate. This was seen with one domain.
- Someone who knows your server's address can still reach the app directly, around Cloudflare. If you
  use Cloudflare to protect an app, allow only Cloudflare's addresses in your firewall.

## Proof that a domain is yours

If your install has more than one team, Podnest also asks for a TXT record. It shows the record to
add, and only your team's record counts.

## If it still does not work

- Delete other A, AAAA or CNAME records with the same name.
- Check that ports 80 and 443 are open, also in your provider's firewall.
- At Cloudflare, set the record to "DNS only" until the domain is live.
- A name under your apps domain that no app uses shows a TLS error, not a page. With
  [one certificate for all apps](/docs/domains/certificates/#one-certificate-for-all-apps), it shows
  a 404 page.
- If the domain has CAA records, one must allow `letsencrypt.org`.

## Limits

When a new app or address goes live, a visitor of any site on the server can lose one request in
that moment, mostly on a busy server. A new version of an app that is already live does not do this.
