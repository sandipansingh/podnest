---
title: Secret stores
description: Read env vars from Vault, Infisical and other stores at each deploy.
sidebar:
  order: 4
---

:::caution
Experimental. Tried with a test Vault only, not with a store that runs for real.
:::

An env var of an app or a Compose project can point to a value in a secret store instead of holding
it. This does not work for databases and one-click services.

## Connect a store

Choose **Settings**, then **Connections**, then **New connection**. Pick the provider under
**Secret stores**: Vault or OpenBao, Infisical, Doppler, Phase, AWS Secrets Manager or Parameter
Store, Azure Key Vault or Scaleway. From version 0.1.5-preview.6 there is also
[1Password](#1password), and from the version after 0.1.5-preview.7 [Oracle Cloud](#oracle-cloud). Fill in the fields and save.

**Give Podnest a token that reads only what your apps need.** Whoever may change env vars and use the
connection can read everything the token can read, by deploying an app that shows it.

## 1Password

**Experimental:** never tried with a real 1Password account. Podnest reads 1Password only through
**1Password Connect**, a small server that you run yourself. A service account does not work.

Enter the address of your Connect server, and a token that may read only the vaults your apps need.
The address cannot be `127.0.0.1`, and only the first team can use one in a private network.

A path is `vault/item/field` or `vault/item/section/field`. You can also paste the **secret
reference** that 1Password copies, which starts with `op://`. If a name has a `/` in it, use its id.

## Oracle Cloud

**Experimental:** never tried with a real account at Oracle.

Make a user in Oracle Cloud that only Podnest uses, and add an **API key** to it. Oracle then shows the
text of a configuration file with the user, the fingerprint, the tenancy and the region, and gives you
the private key as a `.pem` file. Copy them into the fields. The key must not have a password.

Allow the user's group to read the secrets of one compartment:
`Allow group podnest to read secret-bundles in compartment shop`.

A path is the name of a secret, such as `database-url`. Podnest reads its current version.

## Use it in an env var

1. Open the app, choose **Env vars**, then **Add env vars**.
2. Choose **In a secret store**.
3. Give the variable a name, pick the store and write the **Path**. The field says how that store
   writes paths. In Vault it looks like `shop/production#DATABASE_URL`.
4. Choose **Add**, then deploy.

## When the value is read

Podnest reads the value once, at the start of each deploy, and keeps it encrypted with that deploy.

- A changed secret needs a new deploy.
- [Going back](/docs/apps/rollback/) brings the old value with it.
- If the store does not answer, the deploy fails and the running version stays. The deploy says which
  env var could not be read.
