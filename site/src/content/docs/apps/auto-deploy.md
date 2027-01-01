---
title: Deploy on push, on a tag, or from a link
description: Start deploys by themselves.
sidebar:
  order: 7
---

Pushes from GitHub were tried for real. Messages from other Git hosts were tested with stand-ins only,
so treat pushes as experimental.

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

## Without a webhook

Use this if your Git host cannot reach Podnest, such as at home or behind a VPN, or if the app has
only the address of a public repository. In the app's **Settings**, under **Without a webhook**,
set **Look for new commits** to every 5 or 15 minutes, or every hour. It is off by default.

- Podnest asks the Git host for the newest commit of the branch, or for its tags, and deploys what is
  new. Everything else on this page counts as for a push, also `[skip ci]` and the tests.
- If the newest commit was not deployed yet when you switch it on, or when you choose another branch,
  Podnest deploys it. An app that was never deployed waits for a new commit, or for you.
- It sees only the newest commit. If that one says `[skip ci]`, the ones before it wait too.
- You can use it together with a webhook. A commit is still deployed only once.
- If the Git host does not answer, the settings say why. Podnest then asks less often, at least every
  6 hours, and goes on as before after the first good answer.
- A look can come a few minutes late, because Podnest asks one Git host for at most 20 repositories a
  minute, and for 10 of one team. Apps of one team with the same repository and branch
  share one question.
- **Everyone who can push to the branch decides what runs in the app.** You need the right to deploy to
  switch it on.
- A copy of an app does not look by itself, and neither does a preview. Switch it on for the copy.

## One app after another

If a new version of one app needs the new version of another, such as a website and its API, choose the
API in the website's **Settings**, under **Order of deploys**. It is off by default.

- It counts when both are deployed at the same time: by one push, with **Deploy all**, or because you
  started both. An app that is deployed alone does not wait.
- If the other app fails, this one is not deployed and keeps its old version. Its deploy says why.
- Podnest waits for 2 hours at most, also if the other app waits for its tests or for a quiet time.
- Both must be in the same environment. Two apps cannot wait for each other.
- A copy of an app or a project starts without this choice, and a preview never waits.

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
