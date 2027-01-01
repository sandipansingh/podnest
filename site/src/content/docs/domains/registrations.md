---
title: Renewing domains
description: Hear weeks before one of your domains runs out, wherever you bought it.
sidebar:
  order: 6
---

If you forget to renew a domain, its sites and its mail stop, and somebody else can buy it. Podnest can
warn you, also if you bought your domains at different companies.

It comes with version 0.1.5-preview.12, and is **experimental**.

## Switch it on

It is off for each team. Choose **Settings**, then **Domain registrations**, then **Switch on**.

- The page shows how many days each domain has left.
- Your team gets a message 30 days and 7 days before the end, and one when the domain was renewed.
- Messages go to [the places](/docs/integrations/notifications/) that get news about domains.

Most companies renew a domain by themselves. Then the message is a reminder to check that the payment
there still works.

## What leaves your server

Podnest asks the public registry of each ending, such as the one of `.com`, with the protocol RDAP. The
registry sees the name of the domain and the address of your server. For `www.shop.com` Podnest asks for
`shop.com`. For a name such as `a.b.co.uk` it first asks for `co.uk`, then for `b.co.uk`. It also
downloads the public list of registries from IANA.

Podnest asks once a week, and once a day when less than 60 days are left. While it is off, it asks
nobody.

## Limits

- Some endings have no such registry, or it does not tell the date. Many country endings are like that.
  Those domains show as **Not known**, and nobody is warned about them.
- Podnest cannot renew a domain. Do that where you bought it.
- Only domains that lead to your apps are checked.
