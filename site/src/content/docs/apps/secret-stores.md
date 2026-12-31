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
Store, Azure Key Vault or Scaleway. Fill in the fields and save.

**Give Podnest a token that reads only what your apps need.** Whoever may change env vars and use the
connection can read everything the token can read, by deploying an app that shows it.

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
