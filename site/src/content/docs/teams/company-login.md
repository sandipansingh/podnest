---
title: Company login (OIDC and SAML)
description: Let your team sign in with your company's identity provider.
sidebar:
  order: 4
---

:::caution
Experimental. It was tried with Keycloak only. Okta, Microsoft Entra ID and Google Workspace are not
tried yet.
:::

Under your team, open **Company login** and choose **Add company login**. Prefer OpenID Connect if
your provider offers both.

## OpenID Connect

Give a name, your email domains (such as `acme.com`), the issuer address, the client ID and the
client secret. Copy the callback address that Podnest shows into your provider.

## SAML

Create the connection, then paste your provider's metadata XML. Give the provider the metadata and
entity ID that Podnest shows. **Encrypted SAML answers are not supported**, so switch encryption off
at the provider.

## Let new people join without an invite

Normally a person needs an invite, also with the company login. To change that, choose **Change** at
the company login and pick a role under **People who are new here**. Somebody who signs in for the
first time then joins the team with that role. It can be any role except Owner.

- Only list domains that belong to your company. Podnest does not check that.
- Let your provider decide who may use Podnest. With Google, set the app's user type to **Internal**.
  Otherwise people who left, but still have a Google account with their old address, could join.
- An email that already has an account here does not join by itself. So whoever you removed stays
  out until you invite them again, unless you also delete their account.
- This was tested with a stand-in for a provider, not with a real one.

## Show it on the sign-in page

People normally type their email before Podnest finds their company login. To save them that, choose
**Change** at the company login and switch on **Show it on the sign-in page**. The page then has a
button with the name of the login. Everybody who opens the page sees that name, so it is off until
you switch it on. Only the first team of an install can do this, because all teams share the page.

## Company login only

Switch this on to make people of the team use the company account. Owners can still get in another
way, so a broken provider does not lock everybody out. Sessions that already exist do not end.
