---
title: Deploy from Git
description: Connect a Git host, deploy a repository and deploy again on every push.
---

Podnest builds your app from a Git repository. A public repository needs no setup: give its address
when you create the app.

Podnest is an early preview. These pages describe what is in the main branch, which can be newer
than the preview.

:::caution
Connections to Git hosts are **experimental**. They were tested against stand-ins, not with real
accounts.
:::

## Public repository

In **New app**, enter the address, or `owner/name` for GitHub.

## Private repository

Connect the host once, then pick the repository:

| Host | Page |
|---|---|
| GitHub | [Connect GitHub](/docs/git/github/) |
| GitLab | [GitLab](/docs/git/gitlab/) |
| Bitbucket | [Bitbucket](/docs/git/bitbucket/) |
| Gitea and Forgejo | [Gitea and Forgejo](/docs/git/gitea/) |
| Azure DevOps | [Azure DevOps](/docs/git/azure-devops/) |
| Anything else | [Any Git address](/docs/git/any-address/) |

A connection belongs to a team, and only an Owner can add one. Everyone who can take code through a
connection can read that code, so roles limit who may use it.

## Deploy on every push

See [deploy on push, on a tag, or from a link](/docs/apps/auto-deploy/) for the choices.

A connection with a webhook deploys a new commit on the app's branch. A push that arrives while
Podnest is away is picked up later: it looks on start and every 6 hours.

GitHub set up through [Connect GitHub](/docs/git/github/) sends pushes by itself. For other hosts you
add a webhook, as each page says.

Without a connection, an app can use a [deploy hook](/docs/apps/auto-deploy/#from-a-link-deploy-hooks).

## Results on the Git host

For an app with a connection, the host shows next to each commit how its deploy went. Everyone who
can read the repository, so everyone for a public one, sees the names of the project, environment
and app, and the dashboard's address. The reason of a failure is not sent.

## Pull request previews

Podnest can build a [preview of each pull request](/docs/apps/previews/).

## Things to know

- **Git submodules must be public.** They never get your token or SSH keys.
- Builds never reach a private network.
- A server that reaches the internet only through a web proxy cannot fetch from Git.
- For a ready image that needs a login, see [private images](/docs/apps/private-images/).
