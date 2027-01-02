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
The app shows the entry as "Podnest" with your dashboard's domain. After your password, Podnest then asks for a code. You also get 10 recovery codes for a lost phone.
Keep them somewhere safe.

### For a whole team

An owner who has codes can require them from everyone: in the team's **Settings**, under **Two-factor
codes for everyone**, choose **Require codes**. This works from version 0.1.5-preview.5, and is
experimental.

- People without codes can still sign in, but reach nothing of the team until they set codes up.
  Their API keys for the team stop too, so tell them first, or their scripts stop.
- Everyone who has codes is signed out, and signs in again with one. That is also so after a company
  login. A passkey needs no code, but the account must have codes.
- Tokens for [user sync](/docs/teams/user-sync/) and deploy hooks go on.
- For a new phone, switch codes off and on again. For a lost phone without recovery codes, use the
  command on the server below.

## Passkeys

Add a passkey to sign in with your fingerprint, face or security key. A passkey works for one
dashboard address only, so it stops working if you change the domain. Passkeys have not been tried
with a real phone or security key yet, or in Safari or Firefox.

## Podnest as an app on your phone

From version 0.1.5-preview.11, you can put the dashboard on your phone's home screen. It then opens
in its own window, without the browser's bars. It needs the internet, as the page does.

- **Android, in Chrome:** open the menu and choose **Add to home screen**, then **Install**.
- **iPhone, in Safari:** tap **Share**, then **Add to Home Screen**.

On a computer, Chrome and Edge show an install button in the address bar. Tried with Chrome on a
computer so far, not with a real phone.

## Where you are signed in

See your sessions and end the ones you do not know.

A sign-in lasts 30 days. The owner of the install can choose 1, 7, 30 or 90 days in the settings,
under **Sign-in**. A shorter time also counts for everybody who is signed in now.

## If you cannot sign in

The owner of the install can help somebody who is not an owner. In the team, under **People**, choose
**Help to sign in** next to their name. Podnest then makes a link for a new password, or removes their
two-factor codes and passkeys if they lost their phone.

The person who runs the server can help everybody, from its terminal:

```sh
sudo podnest-admin reset-password you@example.com
sudo podnest-admin reset-two-factor you@example.com
sudo podnest-admin change-email old@example.com new@example.com
```

## Delete an account

Under **Leave Podnest**, choose **Delete account**. You leave all your teams, and your API keys and
passkeys are deleted. Projects stay with the team, and so does the history of what you did, with your
name and email in the entry about the deletion. It cannot be undone.

- If you are the last owner of a team, make somebody else an owner first, or delete the team.
- An account that your company manages can only be deleted there. If a
  [company login](/docs/teams/company-login/) lets new people join, that is also so for every account
  with an email of its domains. Only the owner of the install can delete those, once they are in no
  team. Their people also cannot change their email.

Somebody who was removed from their last team still has an account, but can reach nothing. The owner
of the install finds these accounts on the **Teams** page, under **People without a team**, and can
delete them. Afterwards the same email can be invited again.
