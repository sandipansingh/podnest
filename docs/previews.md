# Previews of pull requests and branches

Each pull request can get its own copy of an app or a Compose project, at `https://<app>-pr-<number>.<apps domain>`.
Previews are off until you switch them on for an app, on its **Previews** tab. The tab also shows the
open previews, and is where a person approves one from a fork.

- A push to the pull request updates its preview. Closing the pull request removes it.
- A preview has the settings, the login gate, the env vars and the config files of the app. They are
  copied with each push. What you set on the preview itself wins. Volumes and folders of the server
  are never copied. A pull request from a fork gets no env vars and no config files.
- **A preview can change live data**, unless you give it a copy (see below). It gets the same
  `DATABASE_URL` as the app. It cannot reach a private database in another environment of Podnest,
  but it can reach one that is open to the internet or hosted elsewhere.
- Everyone who can push to the repository can run code with the app's env vars. This includes bots
  that open pull requests from a branch of the repository itself, such as Dependabot.
- A pull request from another repository (a fork) gets no env vars, and nothing of it is built until
  a person approves that commit. Each new commit needs a new approval, and so does a pull request
  that was closed and opened again. Azure DevOps and Bitbucket do not give out the code of forks, so
  they never get a running preview there.
- Closing or merging the pull request removes the preview. If the message about it gets lost, such as during an
  update of Podnest, Podnest asks the Git host itself, on every start and once an hour. It removes
  nothing if the host does not answer or refuses. It cannot ask Azure DevOps, so close the preview by hand there.
- An app can have 10 previews at once, those of branches too. 10 more pull requests from forks can wait for an approval.
  Previews count for the limits of the team and the project.
- A pull request that got no preview is named on the **Previews** tab for 7 days, with the reason, such
  as that 10 are open. Its next push tries again.
- With `[skip preview]`, `[skip ci]`, `[ci skip]`, `[no ci]`, `[skip cd]` or `[skip deploy]` in its title, a pull
  request gets no preview, and an open one keeps its version. In the message of its newest commit, the
  same words count for that commit: nothing is built until one without them. The entry on the tab still
  takes a place then. A branch with such a newest commit gets none.

## Only for pull requests that touch the app

Several apps can come from one repository. With the tick **Only for pull requests that change what this
app watches**, one gets a preview only if it changes something under **Only if one of these changed** in
the app's settings. The tick is off at first, because a frontend may need the preview of its backend.

- Podnest compares the newest commit with the place where the pull request began. What others changed
  in the target branch since does not count.
- A later push that touches the app brings the preview. One that is open stays and follows each push as
  before.
- If Podnest cannot compare them, it makes the preview.
- Branches without a pull request are not compared.

## Pull requests into other branches

An app gets previews of the pull requests into its own branch. If it has no branch, that is the main one
of the repository. Bitbucket and Azure DevOps do not say which one that is, so there an app without a
branch takes all pull requests.

With the tick **Also pull requests into other branches** (`any_base`), it takes those into every branch.
That is for stacked pull requests, where one goes into the branch of another. The tick is off at first.
Apps without a branch that had previews before this choice existed took all of them, so it is on for them
until somebody changes the preview settings.

## Only when somebody asks for one

- **A label.** With a text in **Only with this label**, a pull request gets its preview when it gets that
  label, and loses it with the label. Upper and lower case do not matter. The field is empty at first,
  which means every pull request. Previews that are open when you fill it in stay until something changes
  on their pull request. GitHub, GitLab, Gitea and Forgejo tell Podnest about labels; Bitbucket and
  Azure DevOps do not, so the field is refused there. At Gitea and Forgejo, the webhook must also send
  the events of labels.
- **A button.** **Make a preview** makes one of a branch, also while previews are off. It follows each
  push until the branch is deleted or somebody removes it. If the branch gets a pull request, the preview
  goes on with that one and ends with it. If it cannot be made, the tab says why.
- **The API.** `POST /services/{id}/previews` with `{ "branch": "feature/search" }` does the same. It needs the
  rights to make services and to deploy.

A pull request from a fork still waits for an approval, with the label too.

## Previews of a finished image

An app that runs a finished image has no pull requests of its own. A CI job builds and pushes the image,
then asks for the preview:

- `POST /services/{id}/previews` with `{ "tag": "pr-12", "pull_request": 12, "days": 14 }`. The answer
  holds the ID of the preview. The same number again deploys it again, also with the same tag, because
  the image behind it can be newer.
- `DELETE /services/{id}/previews/pull-requests/12` closes it. Without that, it is closed after `days`
  without another call: 1 to 90, and 14 if it is left out.
- Only the tag can be chosen. The name of the image always stays the app's own (`with_tag`).
- The API key needs the rights to make services and to deploy. For a private registry it must also be allowed to read
  that connection, as for changing the image by hand.
- Such a preview gets the env vars of the app, and nobody approves it: whoever can push the image and has
  the key decides what runs. So the CI job must not run for forks.
- Podnest writes no comment, because it does not know which repository the image comes from.
- Compose projects cannot do this, because their images are named in the file.

## Env vars only for previews

Under **Env vars only for previews** on the **Previews** tab, a preview gets other values than the app, such
as the key of a test account. The list is empty at first.

- They go before those of the app. What you set on one preview itself goes before both.
- `${PODNEST_URL}` in such a value becomes the address of each preview, with `https://`. It is what the
  preview gets in `PODNEST_URL`, and it is empty if visitors cannot open the preview.
  `${PODNEST_PULL_REQUEST}` becomes the number, and is empty for a branch. Both are known before the
  first build. In the app's own env vars they stay as they are written.
- An open preview gets a change with its next push.
- A pull request from a fork never gets them.
- Everyone who can push to the repository can read them in a preview.

- The state of a preview is shown next to its commit as `podnest/<project>/<environment>/<app>/preview`, with
  the app's own environment. It is the same for every pull request, so GitHub can require it before a merge.

## The number of the pull request

The build and the containers of a preview get the env var `PODNEST_PULL_REQUEST` with the number, such
as `7`. The app itself and previews of branches do not have it. An env var of yours with the same name
wins. A Dockerfile asks for it with `ARG PODNEST_PULL_REQUEST`, except in a build on GitHub's machines,
where it is a build secret like every other env var.

With it, a frontend finds the backend of the same pull request. If both apps come from one repository
and have previews on, the backend `api` is at `https://api-pr-7.<apps domain>`:

```js
const number = process.env.PODNEST_PULL_REQUEST
const api = number ? `https://api-pr-${number}.apps.example.com` : 'https://api.example.com'
```

## A comment on the pull request

Podnest writes one comment on each pull request with a preview, and changes the same one later. It
says where the preview is, which commit it shows, and when it was removed. Several apps of one
repository each write their own.

- A failure is named without its reason, and the comment holds nothing else, because anyone can read
  the pull requests of a public repository. That also makes the address public: use the login gate if
  only your team may open previews.
- A pull request from a fork gets a comment only after a person approved it.
- The connection must be allowed to write comments. If it is not, previews work without them.
  Podnest tries a few times, and again with the next push.
- **GitHub:** the app needs the permission "Pull requests: Read and write". Apps that were connected
  before this feature came only read them. Change it at GitHub in the settings of the app, under
  Permissions, and then accept it where the app is installed. The permission also allows more, such as
  changing, closing and reviewing pull requests; Podnest uses it only for this comment.
- **Gitea and Forgejo:** the token also needs to write issues. GitLab, Bitbucket and Azure DevOps need
  nothing new.
- **After an update from an older version,** previews that are already switched on start to write
  comments by themselves where the connection allows it.
- An app that visitors cannot open, such as a worker, has no address and gets no comment.
- If you delete the comment, that preview gets no other one.
- Take away the tick on the **Previews** tab to have no comments.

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

## Compose projects

A Compose project whose file comes from a Git repository gets previews too, on the **Previews** tab of
its page. A project that was pasted in has no pull requests, so it has none.

- Each preview runs the whole file of its branch, with containers, a network and volumes of its own.
  The volumes start empty. Nothing of the live project is read or changed, but an env var with the
  address of a database elsewhere leads the preview there too.
- The first page is at `https://<project>-pr-<number>.<apps domain>`, and further ones at
  `https://<project>-pr-<number>--<service>.<apps domain>`. The comment on the pull request and the tab
  list all of them.
- A push keeps the volumes. Closing the pull request removes them with everything else, and there is no
  way to get them back.
- A preview opens no ports of the server, does not run on a Docker Swarm, and gets no folders of the
  server, also if the owner allowed them for the project. A file that needs a folder of the server
  fails in a preview, with the reason in the log.
- A pull request from a fork waits for a yes like any other. It gets no env vars and no logins of
  registries, so a file that needs a private image or a value such as `${PASSWORD:?}` does not start
  there. Set the value on the preview itself if a stranger's code may have it.
- A copy of a database with hidden data is only for apps.

## A copy of the database with hidden data

Under **Data of previews** you choose a PostgreSQL, MySQL or MariaDB database of the app. Each new
preview then gets a database of its own, with a copy of the data in which personal data is hidden.
Previews that are already open stay as they are.

How it works:

1. The preview gets a new, empty database with its own password. Env vars that lead to the real
   database, also those of the project and the team, lead to the new one from the start. So does the
   app's connection to it.
2. Podnest loads the newest finished backup into a container without a network, hides the data
   there, and looks at every row again.
3. Only then is the result copied into the database of the preview, and the preview is built.

If any step fails, the preview gets no data and does not run. The **Previews** tab says why, with a
button to try again. The next push also tries again.

What happens to each kind of column:

| Column | In the copy |
|---|---|
| Text | `x` and random letters. The same text becomes the same letters, so links between tables work. With an `@`, it ends in `@example.com` |
| JSON, lists, files | Empty |
| Date | 1 January of the same year |
| UUID | Another one. The same UUID becomes the same other one |
| Number with a name such as `sms_code`, `pin` or `otp` | Empty, or 0 |
| Other numbers, yes or no, times, choices from a fixed list | Stay |
| Anything else | Empty. If the column cannot be empty, there is no copy until you add a rule |

Two lists change this. Write each column as `table.column`; `*` is any text.

- **Columns that stay** are not hidden. Add what the app needs to work, such as `orders.status`.
- **Columns to empty** are for numbers and times that are personal, such as a phone number.

Good to know:

- **Numbers and times stay by default.** Look through your tables for personal ones.
- Passwords are hidden too, so nobody can sign in to the preview with a real account. Sign up in the
  preview, or let the app make a user for tests when it starts.
- If the code of the app names fixed UUIDs, let their columns stay, in every table that uses them.
- Whoever can write a row into the real database can see in the next copy which other rows have the
  same text.
- Only one database is copied. If the env vars lead to further ones, the preview gets their real
  login. A private database cannot be reached from a preview, but one that is open to the internet can.
  A database that the app is connected to in Podnest is left out instead, unless it is the copied one.
- Hiding may take an hour and needs free space on the server, about as much as the database, twice.
- Tables in which frameworks note their migrations stay. So do the names of tables and columns,
  comments, and the code of functions, triggers and views.
- Pull requests from forks never get a copy.
- The preview gets no config files of the app, because a file can hold the login of the real database.
  Add what it needs on the preview itself.
- Env vars from a secret store are read at each deploy, so Podnest cannot see where they lead. While the
  app, its environment, its project or its team has one, such previews do not run.
- To switch it on, a person needs the right to restore backups and to change the real database.
- The data is copied once for each preview. Close the preview and push again to get newer data.
- Each database counts for the limits of the team, with the memory of the real one. Closing the
  preview puts it into the bin.
- A database that is connected to another one, such as through a foreign server or a subscription,
  cannot be copied.
- If the env vars hold other logins, such as of a mail service, the preview gets those as they are.
