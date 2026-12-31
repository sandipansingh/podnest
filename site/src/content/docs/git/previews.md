---
title: Pull request previews
description: Build each pull request at its own address.
---

With previews on, a pull request gets its own copy of the app with its own address. The preview is
removed, with what it saved, when the pull request is closed.

It needs an app whose code comes from a connected Git host that tells Podnest about pull requests,
and an apps domain for the address. Turn previews on in the app's **Previews** section.

At most 10 previews of an app run at once.

## Secrets

Everyone who can push to the repository can run code with the env vars of the app. To keep a value
out of previews, set another value on the preview itself.

## Pull requests from forks

Code from another repository is a stranger's code. Nothing of it is built until a person approves that
commit, and each new commit needs a new approval. It gets no env vars of the app.

:::caution
A stranger's code can misuse your server, for example to attack others. Read it before you approve.
:::
