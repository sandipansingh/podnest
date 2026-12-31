# Previews of pull requests and branches

Each pull request can get its own copy of an app, at `https://<app>-pr-<number>.<apps domain>`.
Previews are off until you switch them on for an app, on its **Previews** tab. The tab also shows the
open previews, and is where a person approves one from a fork.

- A push to the pull request updates its preview. Closing the pull request removes it.
- A preview has the settings, the login gate and the env vars of the app. They are copied with each
  push. What you set on the preview itself wins.
- **A preview can change live data.** It gets the same `DATABASE_URL` as the app. It cannot reach a
  private database in another environment of Podnest, but it can reach one that is open to the
  internet or hosted elsewhere. Set another `DATABASE_URL` on the preview to prevent this.
- Everyone who can push to the repository can run code with the app's env vars. This includes bots
  that open pull requests from a branch of the repository itself, such as Dependabot.
- A pull request from another repository (a fork) gets no env vars, and nothing of it is built until
  a person approves that commit. Each new commit needs a new approval, and so does a pull request
  that was closed and opened again. Azure DevOps and Bitbucket do not give out the code of forks, so
  they never get a running preview there.
- An app can have 10 previews at once, those of branches too. 10 more pull requests from forks can wait for an approval.
  Previews count for the limits of the team and the project.

## Branches without a pull request

Branches have a switch of their own on the same tab, with a filter for their names and a limit from 1
to 10. A branch gets its copy at `https://<app>-git-<branch>.<apps domain>`.

- The next push to a branch makes the preview. Podnest asks the Git host for the newest commit of the
  branch and never trusts the message alone.
- In the filter `*` is any text and `?` is one character. Without a filter, every branch counts. The
  branch that the app itself follows never gets one.
- Deleting the branch at the Git host removes the preview. Podnest looks twice, 10 seconds apart, and
  also once an hour, because a message can get lost. It removes nothing if the host lists no branch
  at all, or more than 4 MB of them.
- When a pull request of the branch gets a preview, it takes over the one of the branch: the same
  copy, at the same address, with what you set on it. After the pull request is closed, the next push
  to the branch brings it back.
- If the app itself changes to the branch, the preview is removed.
- An old Git server may not say which branch is the main one. Name the branch in the app then, or no
  branch gets a preview.
- Of one app, 20 pushed branches can wait for a look. Further ones are dropped until their next push.
- At the limit, further branches get none until one is free and they are pushed again.
- They get the env vars of the app, like pull requests from the same repository. Forks have no part in
  this: only branches of the repository itself count.
- Azure DevOps and Bitbucket name only the first branch when one push changes several. The others get
  their preview with their next push. Open ones are always updated.
