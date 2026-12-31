---
title: Deploy on push, on a tag, or from a link
description: Start deploys by themselves.
sidebar:
  order: 7
---

Messages from Git hosts were tested with stand-ins, not with real accounts, so treat pushes as
experimental.

## On a push or a tag

This needs a connection to your Git host, with its messages switched on. In the app's **Settings**,
choose **Deploy when someone pushes**:

- **New commits on the branch**, or
- **A new tag**. The highest version deploys, not the tag pushed last.

With **Only if one of these changed**, list folders or files, one on each line, such as `apps/web`.
They count from the top of the repository, not from the app's folder. A `!` in front leaves one out.

Your Git host shows next to each commit how its deploy went. Everyone who can read the repository
sees the names of the project, environment and app there, and the address of your dashboard. For a
public repository that is everyone.

## Only after the tests passed

For apps from a GitHub connection. In the app's **Settings**, under **Tests**, switch on **Deploy a
push only after its tests passed**. It is off by default and experimental.

- Podnest waits for everything that GitHub shows next to the commit: GitHub Actions and other
  services. It looks twice, at least a minute after the push, because some tests appear late. What
  Podnest writes there itself does not count, and neither does anything else whose name starts with
  `podnest/`, or what ran for a pull request from a fork.
- If a test fails, the version is not deployed. The **Deploys** tab names the test. If it passes when
  you run it again at GitHub, the version is deployed by itself.
- A commit without any test, or with skipped ones only, is not deployed, unless you allow it. Then it is deployed after 3 minutes.
- Podnest looks for 2 hours. After that, push again or press **Deploy it anyway**.
- A newer push takes the place of the one that waits. With many pushes and slow tests, a version
  goes live only once a push had enough time.
- **Deploy** in Podnest, deploy hooks and previews never wait.

If you connected GitHub before this existed, Podnest's app there needs
[one more permission](/docs/git/github/#let-podnest-see-your-tests).

## From a link (deploy hooks)

A deploy hook lets another program start a deploy. Open the app's **Settings**. Under **Deploy
hooks**, type a name and choose **Create deploy hook**. Copy the address. It is shown only once. The
other program calls it with `POST`:

```sh
curl -X POST https://deploy.example.com/api/v1/hooks/deploy/YOUR-TOKEN
```

Anyone who has the address can deploy the app, so keep it private.
