---
title: Your account and signing in
description: Passwords, two-factor codes, passkeys and sessions.
sidebar:
  order: 1
---

Everything here is under **Your account**, at the bottom of the menu.

## Password

A password has at least 10 characters. Changing it signs you out everywhere else.

## Two-factor codes

Under **Two-factor codes**, choose **Switch on** and scan the QR code with an authenticator app on your phone.
After your password, Podnest then asks for a code. You also get 10 recovery codes for a lost phone.
Keep them somewhere safe.

## Passkeys

Add a passkey to sign in with your fingerprint, face or security key. A passkey works for one
dashboard address only, so it stops working if you change the domain. Passkeys have not been tried
with a real phone or security key yet, or in Safari or Firefox.

## Where you are signed in

See your sessions and end the ones you do not know.

## If you cannot sign in

The person who runs the server can help, from its terminal:

```sh
sudo podnest-admin reset-password you@example.com
sudo podnest-admin reset-two-factor you@example.com
sudo podnest-admin change-email old@example.com new@example.com
```
