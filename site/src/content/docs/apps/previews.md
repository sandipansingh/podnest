---
title: Previews of pull requests and branches
description: Give each pull request or branch its own copy of an app.
sidebar:
  order: 8
---

Each pull request can get its own copy of an app or a Compose project at `https://<app>-pr-<number>.<apps domain>`. Open
the app, choose **Previews**, and switch them on.

A push to the pull request updates its preview. Closing the pull request removes it.

Podnest writes one comment with the address on the pull request and keeps it up to date. If your GitHub
app may only read pull requests, give it the permission **Pull requests: Read and write** in its
settings at GitHub, and then accept that where it is installed. Gitea and Forgejo tokens need to write
issues. Without it, previews work and only the comment is missing. Take away the tick on the
**Previews** tab if you want no comments.

A preview gets the env vars of the app, and from version 0.1.5-preview.11 also its config files. It never
gets its volumes. What you set on the preview itself wins. If a pull request got no preview, the **Previews** tab says why.

### The button "View deployment" at GitHub

GitHub can also show its own button **View deployment** in the pull request. It is off until you allow it:

1. At GitHub, open the settings of Podnest's app, then **Permissions & events**.
2. Under **Repository permissions**, set **Deployments** to **Read and write**, and save.
3. Accept the change where the app is installed: **Settings**, **Applications**, **Installed GitHub
   Apps**, **Review request**.

The next deploy of a preview then adds the button. Pull requests from forks do not get it. Closing the pull request takes it away. GitHub lists
all previews of an app under one environment, **Preview of &lt;project&gt;/&lt;app&gt;**.

## Leave out some pull requests

This works from version 0.1.5-preview.11.

- Write `[skip preview]` in the title of a pull request, and it gets none. `[skip ci]` and the other
  words of [automatic deploys](/docs/apps/auto-deploy/) count too. In a commit message they count for that
  commit, which is not built.
- If several apps come from one repository, fill in **Only if one of these changed** in each app's
  settings. Then tick **Only for pull requests that change what this app watches** on its **Previews**
  tab. A later push that touches the app still brings its preview.

## Previews of stacked pull requests

Only pull requests into the branch of the app get a preview. If yours build on each other, tick **Also pull
requests into other branches** on the **Previews** tab. This works from version 0.1.5-preview.11.

## Make a preview only when you ask for it

This works from version 0.1.5-preview.11.

- Write a label into **Only with this label**, such as `preview`. A pull request then gets its preview
  when it gets that label, and loses it with the label. This works with GitHub, GitLab, Gitea and
  Forgejo. At Gitea and Forgejo, tick the events of pull request labels in the webhook too.
- Or leave previews off and choose **Make a preview** for one branch. The preview follows each push until
  the branch is deleted or you remove it. The same from a script:

```sh
curl -X POST https://deploy.example.com/api/v1/services/<app ID>/previews \
  -H "Authorization: Bearer $PODNEST_API_KEY" -H "Content-Type: application/json" \
  -d '{ "branch": "feature/search" }'
```

## Previews of an image that your CI builds

This works from version 0.1.5-preview.11, for apps that run a finished image. Let the CI job push the image
with a tag for the pull request, then ask Podnest for the preview:

```sh
curl --fail -X POST https://deploy.example.com/api/v1/services/<app ID>/previews \
  -H "Authorization: Bearer $PODNEST_API_KEY" -H "Content-Type: application/json" \
  -d '{ "tag": "pr-12", "pull_request": 12 }'
```

- Call it again after each push. The preview then gets the newest image, also if the tag is the same.
- Only the tag changes. It is always the image of the app itself.
- The API key needs the rights to make services and to deploy. For a private registry, it also needs the
  right to see connections.
- When the pull request is closed, remove the preview:
  `curl -X DELETE .../services/<app ID>/previews/pull-requests/12` with the same key.
- If nobody calls for 14 days, Podnest removes it. Add `"days": 30` to choose another number, up to 90.
- The preview gets the env vars of the app. Do not run this job for pull requests from forks, and keep the
  API key in the secrets of your CI.

Without CI, **Make a preview** on the **Previews** tab does the same.

## Give previews other env vars

Under **Env vars only for previews**, add values that only previews get, such as the key of a test
account. They go before those of the app. This works from version 0.1.5-preview.11.

If the app needs its own address, write:

```
APP_URL=${PODNEST_URL}
API_URL=https://api-pr-${PODNEST_PULL_REQUEST}.apps.example.com
```

Each preview then gets its own address in `APP_URL`, also in its first build, and the number of its pull
request in `API_URL`. An open preview gets a change with its next push. Pull requests from forks never
get these values.

## Merge only if the preview works

Podnest shows the state of each preview next to its commit at your Git host. The name is the same for
all pull requests of an app, so you can make it a condition:

1. Open a pull request and wait until its preview is there.
2. At GitHub, open the repository's **Settings**, then **Rules**, **Rulesets**, and the rule for your
   main branch. Or open **Branches** if you use branch protection.
3. Choose **Require status checks to pass**, and add `podnest/<project>/<environment>/<app>/preview`.
   The environment is the app's own, such as `production`.

GitHub waits for this check at every commit. It gets none if Podnest deploys nothing, such as a push
that changes none of the folders the app watches, or a pull request from a fork before you approve it.
If you rename the project, environment or app, the check gets a new name too.

## Find the backend of the same pull request

The build and the containers of a preview get the env var `PODNEST_PULL_REQUEST` with the number of the
pull request. The app itself and previews of branches do not have it.

If a frontend and a backend come from one repository and both have previews, the frontend can work out
the address of its backend:

```js
const number = process.env.PODNEST_PULL_REQUEST
const api = number ? `https://api-pr-${number}.apps.example.com` : 'https://api.example.com'
```

A framework may show only some env vars to code in the browser, such as those that start with
`NEXT_PUBLIC_` or `VITE_`. With a Dockerfile, write `ARG PODNEST_PULL_REQUEST` before the build
command. Set the address in its config file at build time then. If you set an env var
with the name `PODNEST_PULL_REQUEST` yourself, yours wins.

## Branches without a pull request

Under **Previews of branches**, choose **Choose branches**. The next push to a branch then makes its
copy at `https://<app>-git-<branch>.<apps domain>`. This works from version 0.1.5-preview.3.

- Give names to take only some branches, one in each line. `*` is any text and `?` is one character,
  such as `feature/*`. Without a name, every branch except the app's own gets a preview.
- Choose how many may be open at once, from 1 to 10. At the limit, a new branch gets none.
- Deleting the branch at your Git host removes its preview.
- When a pull request of the branch gets a preview, it takes over the one of the branch, with what you
  set on it and at the same address.

## Previews of a Compose project

A Compose project whose file comes from Git has the **Previews** tab too. Each preview runs the whole
file of its branch in a network of its own.

- Its volumes are its own and start empty, so a database in the file starts empty. The volumes of your
  project stay untouched.
- Closing the pull request removes the preview with its volumes, and nothing brings them back.
- A preview opens no ports of the server and gets no folders of the server.
- The code of a fork runs only after you approve it. It gets no env vars and no private images.
- If an env var holds the address of a database outside the file, the preview uses that database too.

## Give previews a copy of the database

Under **Data of previews**, choose **Use a copy with hidden data**. Each new preview then gets its own
PostgreSQL, MySQL or MariaDB database, filled from the newest backup of the real one.

- Personal data is hidden before the preview can read it: texts become random letters, JSON, lists
  and files become empty, and dates become 1 January.
- **Numbers, times and choices from a fixed list stay.** If one is personal, such as a phone number,
  add it to **Columns to empty**.
- If the app needs a text to work, such as a status, add it to **Columns that stay**, as
  `orders.status`.
- UUIDs become others, and numbers with a name such as `sms_code` become empty. Nobody can sign in to
  the preview with a real account.
- Only this one database is copied. If the app uses more, previews get their real login.
- If something goes wrong, the preview gets no data and does not run. The tab says why.
- Pull requests from forks never get a copy.
- The preview gets no config files of the app, because one can hold the login of the real database.

## Read this before you switch them on

- **A preview can change live data.** It gets the same `DATABASE_URL` as the app. Give previews a
  copy of the database first to prevent this.
- Everyone who can push to the repository can run code with the app's env vars and config files. This includes bots
  that open pull requests from a branch of the repository, such as Dependabot.
- A pull request from a fork gets no env vars or config files, and nothing of it is built until a person approves
  that commit. Each new commit needs a new approval.
- Azure DevOps and Bitbucket do not give out the code of forks, so those never get a preview.
- An app can have 10 previews at once, those of branches too. Previews count for the limits of the team and project.

Previews were tried with GitHub. With other Git hosts they were tested with stand-ins only. Treat them
as experimental.
