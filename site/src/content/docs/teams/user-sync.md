---
title: User sync (SCIM)
description: Let your identity provider add and remove people.
sidebar:
  order: 5
---

:::caution
Experimental. No real provider was tried yet.
:::

Under your team, open **User sync (SCIM)** and make a token. Give your provider this address and the
token:

```text
https://<your dashboard>/api/v1/scim/v2
```

The token is shown only once. It has power over everyone in the team, so guard it like an Owner's
password.

Your provider adds and removes people. It never changes an Owner. Under **Groups of your company**,
pick a role for each group. Someone in several groups gets Admin first, then your own roles. Without
a role from a group, people are Members.
