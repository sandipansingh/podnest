---
title: Quiet times and planned deploys
description: Keep deploys away from some hours, or plan one for later.
sidebar:
  order: 6
---

These come after version 0.1.5-preview.4. You find both on the app's **Deploys** tab.

## Quiet times

A deploy that is asked for in a quiet time waits until the time is over. This counts for pushes and
deploy hooks too.

1. Choose **Choose quiet times**.
2. Start with **Friday evening to Monday morning** or **Office hours**, or add your own times.
3. Check the time zone and choose **Save**.

- Going back to an earlier deploy never waits.
- A newer deploy replaces the one that waits.
- A deploy that waited gets the env vars and settings of the moment it starts. It does not start if
  the person who asked for it may no longer deploy the app.
- **Start it now** starts a waiting deploy in spite of the quiet time. It needs the right to change the
  app.
- At least one hour of the week must stay open.

## Plan a deploy

Choose **Plan a deploy**, then a day and a time on your clock, in the next 60 days. For code from Git
you can name a commit. Without one, Podnest takes the newest one at that time.

An app has one planned deploy, and a new one replaces it. It does not start in a quiet time. If it
could not start, for example because Podnest was off at that time, the app's **Deploys** tab says why.
