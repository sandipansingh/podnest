# Previews of pull requests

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
- An app can have 10 previews at once. 10 more pull requests from forks can wait for an approval.
  Previews count for the limits of the team and the project.
