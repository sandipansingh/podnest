---
title: Deploy from Git
description: Connect a Git host, deploy a repository and deploy again on every push.
---

Podnest builds your app from a Git repository. A public repository needs no setup: give its address
when you create the app.

Podnest is an early preview. These pages describe what is in the main branch, which can be newer
than the preview.

:::caution
Connections to Git hosts are **experimental**. GitHub was tried for real. The other hosts were tested
against stand-ins, not with real accounts.
:::

## Public repository

In **New app**, enter the address, or `owner/name` for GitHub.

## Private repository

For a single repository, a [deploy key](/docs/git/deploy-keys/) is enough. It works with every Git host
that offers SSH.

For more, connect the host once, then pick the repository:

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

Without a connection, or if the Git host cannot reach Podnest, an app can
[look for new commits itself](/docs/apps/auto-deploy/#without-a-webhook), or use a
[deploy hook](/docs/apps/auto-deploy/#from-a-link-deploy-hooks).

## Results on the Git host

For an app with a connection, the host shows next to each commit how its deploy went. Everyone who
can read the repository, so everyone for a public one, sees the names of the project, environment
and app, and the dashboard's address. The reason of a failure is not sent.

## Pull request previews

Podnest can build a [preview of each pull request](/docs/apps/previews/).

## Private submodules

A Git submodule never gets your token or SSH keys by itself, because whoever can push chooses its
address. To use private ones:

1. Open the app, choose **Settings**, and find **Private submodules from** your connection.
2. Write the name of each repository on its own line, such as `acme/library`. A submodule inside a
   submodule needs its own line too.
3. Save, and deploy.

You need the right to use that connection. In the API, the setting is `submodules`.

- **Whoever can push to the app's repository, or change the app, can read everything in the
  repositories that you name.**
- The addresses in `.gitmodules` may start with `https://`, `git@` or `../`. Podnest always fetches
  with the connection. For Azure DevOps, use the `https://` address or `../`.
- The code of a fork gets no private submodules, also not in a preview that you approved.
- A preview that is open keeps the names it started with until its next push. Close it if you take a
  name away.
- An app with private submodules is built on your server, not with **Build on GitHub**.
- Docker Compose projects cannot use private submodules yet.

## Large files (Git LFS)

From version 0.1.5-preview.6, Podnest fetches files that `.gitattributes` puts in Git LFS, for apps and Compose
projects from Git. There is nothing to switch on. It was tried with Gitea, not with GitHub or GitLab.

- One deploy takes at most 2 GB and 20,000 files, and 2 GB of the server's disk stay free.
- If a file is missing, the deploy fails and the site stays. To deploy without some files, name them
  under `lfs.fetchexclude` in `.lfsconfig`.
- Each deploy loads the files again, which counts for your Git host's limits.
- With a deploy key, only public LFS files come. Use the `https://` address with a token.
- An app with such files is built on your server, not with **Build on GitHub**.

## Things to know

- **Git submodules must be public**, or named as [private submodules](#private-submodules).
- Builds never reach a private network.
- An app stays with the repository that it had at its first deploy. If that one is renamed or deleted and
  another one gets its name, deploys stop and say so. To use the other one, choose any other repository,
  save, and choose it again. This works only if the token may also read about the repository. With a
  token that may only read code, Podnest goes by the name.
- A server that reaches the internet only through a web proxy needs [one setting](#behind-a-web-proxy).
- For a ready image that needs a login, see [private images](/docs/apps/private-images/).

## Behind a web proxy

**Experimental:** tried with the proxy Squid on one machine, not on a closed network.

If your server reaches Git hosts only through a web proxy, write its address into
`/opt/podnest/.env` on the server:

```
PODNEST_GIT_PROXY=http://10.0.0.5:3128
```

If it needs a name and a password, write `http://name:password@10.0.0.5:3128`. Then run
`docker compose up -d engine` in the folder `/opt/podnest`. If you run the installer again, add
the line again.

- It is only for fetching code over `https://` and `http://`. SSH addresses with a deploy key do not use
  it. Neither do questions to the host itself, so apps from a GitHub connection still need a direct way
  out. So do Docker's downloads, which have
  [a setting of their own](https://docs.docker.com/engine/daemon/proxy/).
- The server must be able to look up names such as `github.com`.
- Podnest looks up the address, checks it and gives the proxy only the number, such as
  `140.82.121.4:443`. A proxy that allows only names refuses that.
