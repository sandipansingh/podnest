---
title: Secrets in public pages
description: Get a warning when visitors can read one of your app's secrets.
sidebar:
  order: 12
---

A build tool can put an env var into a script that every visitor downloads. To get a warning when
that happens, open an app, choose **Public secrets**, and switch it on. It is off until you do.

After each deploy, Podnest then opens the page at `/`, and the scripts and styles that it loads. If
the value of a secret env var is in one of them, your team gets a message. The page shows the name of
the env var and the file. People who may not see env vars only see that something was found.

**Experimental.**

## If it finds something

1. Get a new secret from whoever gave you the old one. People may have copied it.
2. Use it only in code that runs on the server, and deploy again.
3. If everybody may read the value, such as a public key, mark the env var as not secret.

## What it does not do

- It never holds up a deploy. It looks when the new version is already live, usually within two
  minutes.
- It never saves or sends the value, or a part of it.
- It finds the value as it is, as text in JSON or HTML, and in base64. Not when a script puts it
  together from parts, or when it is compressed or encrypted.
- It skips values with fewer than 12 characters, and those that are also in an env var that is not
  secret. Of a value longer than 256 bytes, it looks for the start.
- It searches for at most 300 env vars of an app, and the page says how many it left out.
- It reads at most 50 files and 20 MB, and 5 MB of one file. Files at other addresses, other pages
  and scripts that load later are not read.
- Only for apps that visitors can open. Not for Compose projects, and not for previews of an app
  where it is off. A copy of an app starts without it.
- "Nothing found" is no proof that an app is safe.
