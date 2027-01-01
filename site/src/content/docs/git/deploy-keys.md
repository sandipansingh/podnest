---
title: Deploy keys
description: Read one private repository over SSH, without a password or token.
---

A deploy key is an SSH key that opens one repository. Podnest makes it and keeps the secret half
encrypted. Nobody can read that half, not in the dashboard and not through the API.

:::caution
Deploy keys are **experimental**.
:::

## Set it up

1. In **New app** or the new Docker Compose page, enter the SSH address, such as
   `git@github.com:acme/shop.git` or `ssh://git@git.example.com:2222/acme/shop.git`.
2. Choose **Create and show the key**. Podnest makes the app and shows the public half under
   **Settings**, **Deploy key**.
3. Copy it, and add it at your Git host in the settings of the repository. It only has to read.
4. Press **Deploy**.

| Host | Where to add it |
|---|---|
| GitHub | The repository's **Settings**, **Deploy keys** |
| GitLab | The project's **Settings**, **Repository**, **Deploy keys** |
| Gitea and Forgejo | The repository's **Settings**, **Deploy keys** |
| Bitbucket | The repository's settings, **Access keys** |

You need the right to change the app. Everyone who may change an app can read the code that its key
opens.

## The key of the Git server

At the first deploy, Podnest remembers which key the Git server showed. If the server shows another
one later, the deploy fails and your site stays as it is. Somebody could be between the two.

If you know why the key changed, for example because the server was set up again, open **Settings**,
**Deploy key**, choose **Accept a new server key**, and deploy again.

## Deploy on every push

A deploy key only reads. To deploy new commits, let the app
[look for them itself](/docs/apps/auto-deploy/#without-a-webhook), or call a
[deploy hook](/docs/apps/auto-deploy/#from-a-link-deploy-hooks).

## Things to know

- A key works only for the address it was made for. After you change the address, remove the key and
  make a new one.
- Git submodules and large files (Git LFS) never get the key, so they must be public. For a private
  submodule, name it under [private submodules](/docs/git/#private-submodules).
- A copy of the app and the previews of its branches use the same key. Previews of forks do not.
- Moving the project to another team removes the key. An export does not hold it.
- After you remove a key, remove it at the Git host too. A preview that is open keeps the key until
  its next push, or until you close it.
- Your Git server must be reachable like any other Git address. Only the first team may use one in a
  private network.
