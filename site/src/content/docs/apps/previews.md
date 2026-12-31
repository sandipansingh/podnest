---
title: Previews of pull requests and branches
description: Give each pull request or branch its own copy of an app.
sidebar:
  order: 8
---

Each pull request can get its own copy of an app at `https://<app>-pr-<number>.<apps domain>`. Open
the app, choose **Previews**, and switch them on.

A push to the pull request updates its preview. Closing the pull request removes it.

## Branches without a pull request

Under **Previews of branches**, choose **Choose branches**. The next push to a branch then makes its
copy at `https://<app>-git-<branch>.<apps domain>`. This works from version 0.1.5-preview.3.

- Give names to take only some branches, one in each line. `*` is any text and `?` is one character,
  such as `feature/*`. Without a name, every branch except the app's own gets a preview.
- Choose how many may be open at once, from 1 to 10. At the limit, a new branch gets none.
- Deleting the branch at your Git host removes its preview.
- When a pull request of the branch gets a preview, it takes over the one of the branch, with what you
  set on it and at the same address.

## Read this before you switch them on

- **A preview can change live data.** It gets the same `DATABASE_URL` as the app. Set another
  `DATABASE_URL` on the preview to prevent this.
- Everyone who can push to the repository can run code with the app's env vars. This includes bots
  that open pull requests from a branch of the repository, such as Dependabot.
- A pull request from a fork gets no env vars, and nothing of it is built until a person approves
  that commit. Each new commit needs a new approval.
- Azure DevOps and Bitbucket do not give out the code of forks, so those never get a preview.
- An app can have 10 previews at once, those of branches too. Previews count for the limits of the team and project.

Previews have been tested with stand-ins only, not with real accounts at Git hosts, so treat them as
experimental.
