---
title: Who can open the dashboard
description: Let only some IP addresses open the dashboard.
sidebar:
  order: 5
---

Everyone can open the sign-in page at first. You can let only your office or your VPN open it:

1. Open **Settings**, then **Sign-in**. Only an Owner of the first team sees this part.
2. Under **Who can open the dashboard**, choose **Change**.
3. Type the IP addresses, one on each line, such as `203.0.113.7`, or `203.0.113.0/24` for a range.
   Your own has to be among them.

Everybody else then sees "No access". This is also so for the API, API keys, AI tools, the command line
tool and [user sync](/docs/teams/user-sync/): add the addresses they come from.

These stay open for everyone:

- webhooks of Git hosts and deploy hooks, which have their own secret,
- public status pages,
- the sign-in page, but only while an app or an
  [outside program](/docs/domains/other-programs/) has a login gate, because its visitors sign in there. The
  dashboard itself stays closed for them.

## If you locked yourself out

Your address can change, for example at home. On the server, run:

```sh
sudo podnest-admin open-dashboard
```

## Know this

- It works for IPv4. Podnest cannot see the address of somebody who comes by IPv6, so they never get in
  while there is a list. If your browser prefers IPv6, remove the AAAA record of the dashboard's domain.
- A terminal or a log that somebody already has open can stay open for up to an hour.
- You can undo a change of the list only if nobody who gets in now would lose that. Otherwise save the
  addresses again.
- It does not replace a good password and a second factor.
