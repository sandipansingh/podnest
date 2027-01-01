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

- **New commits on the branch**,
- **A new tag**. The highest version deploys, not the tag pushed last. Or
- **Nothing, only when I press Deploy**. Pushes and tags are ignored, and Podnest does not look for
  new commits. **Deploy**, the API and deploy hooks still work, and previews go on. Compose projects
  do not have this choice yet.

With **Only if one of these changed**, list folders or files, one on each line, such as `apps/web`.
They count from the top of the repository, not from the app's folder. A `!` in front leaves one out.

A commit with `[skip ci]`, `[ci skip]`, `[no ci]`, `[skip cd]` or `[skip deploy]` in its message is not
deployed. The next one without it brings its changes along.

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
- **Many pushes in a row.** A build that runs ends first, then the newest push is built. With **Build only the
  newest push** in the app's settings, a new push stops the running build. If you push more often than a
  build takes, no version goes live until you pause.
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

Anyone who has the address can deploy the app, so keep it private. Compose projects have deploy hooks
in their **Settings** too.

The program can say what the deploy is. The list of deploys then shows that message:

```sh
curl -X POST https://deploy.example.com/api/v1/hooks/deploy/YOUR-TOKEN \
  -H "Content-Type: application/json" -d '{ "message": "Release 4.2" }'
```

### Choose the version

A program that builds images can also say which one to run. This is off until you allow it: tick **May
choose the tag of the image** at the deploy hook. For an app from Git the same tick is called **May
choose the commit**.

| Send | What happens |
|---|---|
| `{ "tag": "4.2" }` | The app runs its image with this tag, and keeps it for later deploys. The name of the image never changes. |
| `{ "commit": "3f2a91c…" }` | This commit is deployed. It must be on the app's branch, or the deploy fails. |

Podnest ignores every message that has anything else in it, and deploys the newest version, as
programs such as a CMS expect. Without the tick, a message with a `tag` or `commit` is refused.

### Docker Hub

Use the address as a webhook of your repository at Docker Hub. Podnest then deploys only when the tag
that the app uses was pushed, and ignores the others.

## From the API, with a message

A program with an [API key](/docs/teams/api-keys/) can start a deploy and say what it is. The list of
deploys then shows that message in place of the commit's. It can have up to 1000 characters.

```sh
curl -X POST https://deploy.example.com/api/v1/services/SERVICE-ID/deploys \
  -H "Authorization: Bearer YOUR-API-KEY" -H "Content-Type: application/json" \
  -d '{ "message": "Release 4.2, built by our CI" }'
```
