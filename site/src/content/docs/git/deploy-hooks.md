---
title: Deploy hooks
description: A secret address that starts a deploy of one app.
---

A deploy hook is an address that starts a deploy when another program calls it, for example a content
system after a change or a script.

1. Open the app, then **Deploys**.
2. Under **Deploy hooks**, give the new hook a name.
3. Copy the address at once. Podnest does not show it again.

Call it with `POST`:

```sh
curl -X POST "<the address>"
```

It always deploys the newest commit of the app's branch and replaces a deploy that is waiting.

:::caution
Everyone who knows the address can start a deploy. A hook works until you delete it, also after the
person who made it leaves the team.
:::

Deploy hooks are for apps only.
