---
title: Rollback
description: Go back to an earlier version without building it again.
sidebar:
  order: 6
---

1. Open the app and choose **Deploys**.
2. Under **History**, open the deploy you want back.
3. Choose **Go back to this deploy**, then **Go back**.

The earlier version goes live with the settings and env vars it was built with, without a new build.

![The Deploys tab with the live deploy and the older ones under History](../../../assets/docs/deploys.png)

**Automatic deploys then pause**, so the next push cannot bring the problem straight back. On the
app's **Deploys**, choose **Resume and publish the newest** or **Resume with the next push** when you
are ready.

The command before going live does not run when you go back. Your database stays as it is, unless you
tick **Bring the database back too**. Podnest offers this only if it saved the database for that
version, which you can switch on in the app's settings. Read what will be lost before you confirm.
