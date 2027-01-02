# API

The dashboard, the CLI, the MCP server and users' own scripts all use this one API. The dashboard
has no private back door.

The Foundation thread writes every route below with its real request and answer types. A route that
is not built yet answers `501` with the code `not_built_yet`, so screens can be built before the
server side is ready.

## Rules

- Base path `/api/v1`. JSON only. Field names in `snake_case`.
- Sign in with a session cookie (dashboard) or `Authorization: Bearer <key>` (CLI, MCP, scripts).
- AI apps that run elsewhere use `/mcp`, outside this API, when the setting `mcp.by_address` is on. They
  sign in with OAuth and get an ordinary key for an AI (`crates/api/src/routes/ai_address`).
- Lists take `?limit=` (up to 100) and `?after=<id>`, and answer `{ "items": [], "next": null }`.
- Every change goes through the shared action function, which checks the permission and writes the
  audit record. Its action name is in the API description as `x-podnest-action`.
- Add `?plan=true` to any change to see what would happen without doing it.
- Every change answers with `audit_event_id`, which is what "undo" needs.
- Secrets are never returned. A secret value comes back as `{ "name": "KEY", "secret": true }`.
- Live data (build logs, app logs, deploy state) uses server-sent events. The web terminal uses a
  WebSocket.

Errors always have one shape:

```json
{ "error": { "code": "forbidden", "message": "You need the permission deploys.create.", "field": null } }
```

| Code | Status | When |
|---|---|---|
| `invalid` | 400 | A field is missing or wrong. `field` names it |
| `signed_out` | 401 | No valid session or key |
| `forbidden` | 403 | The permission is missing. The message names it |
| `sign_in_again` | 403 | Changing how you sign in needs a sign-in from the last 10 minutes. After it, send the same request again |
| `company_login_needed` | 403 | The password, code or passkey was right, but the person's team allows only company login |
| `not_found` | 404 | It does not exist, or the caller may not know that it does |
| `conflict` | 409 | Something newer is in the way. The message says what |
| `too_many` | 429 | Too many tries |
| `not_built_yet` | 501 | Planned, not built |
| `planned` | 501 | Built, but not ready in this version. `GET /system/features` lists these features. What already runs goes on |

## Routes

`CRUD` means list, create, read, change and delete. Invites, SCIM tokens
and deploy hooks are only made, listed and deleted (of a deploy hook, `PUT` says whether it may choose the version). Files have no ID, so they are read,
saved and deleted with `?path=`.

| Area | Routes |
|---|---|
| Setup and sign-in | `POST /setup` · `POST /sign-in` · `POST /sign-in/invite/check`, `/sign-in/invite` and `/sign-in/invite/with` · `POST /sign-out` · `GET /me` · `PATCH /me` · `POST /me/email` and `/me/email/confirm` · `POST /me/password` · `/me/sessions` · `/me/passkeys` · `/me/two-factor` · `POST /sign-in/passkey/start` and `/sign-in/passkey` · `POST /sign-in/two-factor` · `GET` and `POST /sign-in/forgot-password` · `POST /sign-in/new-password` · `GET /sign-in/providers` · `GET /sign-in/with/{provider}/start` and `/callback` · `/me/linked-accounts` · `GET /sso/find` and `/sso/buttons` · `GET /sso/{connection}/start` · `GET` and `POST /sso/{connection}/callback` · `POST /sso/{connection}/link` · `GET /sso/{connection}/metadata` |
| Teams | CRUD `/teams` · `GET` and `PUT /teams/{id}/two-factor` · `GET` and `PUT /teams/{id}/app-defaults` · `/members` · `/invites` · `/roles` · `/sso-connections` · `/scim-tokens` · `GET /scim-groups` · `PATCH /scim-groups/{id}` · `/api-keys` · `/limits` · `/scim/v2/*` |
| Audit and undo | `GET /audit-events` · `GET /audit-events/export` · `GET /audit-events/check` · `GET` and `PUT /audit-events/limit` · `POST /audit-events/{id}/undo` · `GET /bin` · `POST /bin/{id}/restore` |
| Plans | `GET /plans` (`?state=waiting`) · `GET /plans/{id}` · `POST /plans/{id}/approve` · `POST /plans/{id}/reject` · `POST /plans/{id}/reveal` |
| Projects | CRUD `/projects` · `GET /projects/{id}/map` · `POST /projects/{id}/duplicate`, also for `/environments` and `/services` · `POST /services/{id}/change-environment` · `GET /projects/{id}/export?format=podnest or compose` · `POST /projects/{id}/export`, which adds Compose projects and, if a person asks, secret values · `POST /projects/import` · CRUD `/environments` · `GET /projects/{id}/visitor-access` · `PUT` at the same address and at `/environments/{id}/visitor-access` (one password or sign-in for all apps below it; `GET /services/{id}/visitor-access` says what an app gets from there) · CRUD `/tags` · `GET` and `PUT /services/{id}/tags` |
| Services | CRUD `/services` · `POST /services/{id}/restart`, `/stop`, `/start` (`stopped` in the service tells whether a person stopped it), `/move` · `GET /services/{id}/logs` (live) · `GET /services/{id}/usage` · `/usage/history` · `GET /services/{id}/containers` · `GET /services/{id}/terminal` (WebSocket) · `GET /services/{id}/requests` · `GET /services/{id}/visitors` · `GET /services/{id}/pending-changes` (what is saved but not in the live version) |
| Compose projects | `POST /compose` · `PATCH` and `DELETE /compose/{id}` · `POST /compose/{id}/show` (the pasted file, or the own files of a project from Git, written to the audit log) · `GET /compose/{id}/services` (the state of each container), `POST …/{name}/restart` (one of them alone) · `GET /compose/{id}/databases` (those that can be backed up on their own) · `GET /compose/{id}/volumes` (which service uses which) · `GET /services/{id}/logs?service=web` (`web` is the name in the file) · everything else as for other services |
| A project in the last 30 days | `GET /projects/{id}/month` |
| Apps that nobody visits, or with too high a memory limit | `GET /room-to-save` |
| Base domain | `GET` and `PUT /projects/{id}/base-domain` · `PUT /environments/{id}/base-domain` (every app there gets `<its short name>.<base>`. The base is an active domain with a star of an app of the same team, and `GET` lists those you can choose) |
| Settings of a service | CRUD `/services/{id}/env-vars` · `GET /services/{id}/missing-env-vars` (names in `.env.example` that are not set) · `/domains` (`dns_account` tells whether a DNS account of the team can create the records; `POST` and `DELETE …/{item}/records` do and undo it; for a star such as `*.shop.com`, the same at `…/{item}/certificate` gets its certificate through that account) · `/volumes` · `/crons` (also `/servers/{id}/crons`, with `POST …/{item}/run`, `GET …/{item}/runs` and `POST …/{item}/runs/{run}/stop`; `GET /crons` lists those of everything you can see) · `GET` and `POST /services/{id}/commands` (one command in a fresh copy of an app), `GET …/{item}` with its output and `POST …/{item}/stop` · `/deploy-hooks` · `GET` `POST` `DELETE /services/{id}/files` · `GET /services/{id}/files/content` · `GET` and `PUT /services/{id}/login-gate` and `/request-logs` · `GET` and `PUT /services/{id}/log-targets` · `GET` and `PATCH /services/{id}/site-rules` (password, IP rules, bots, redirects of paths, compression, search engines, headers, pages) · `GET` and `PUT /services/{id}/servers` (copies on other servers) · `GET /services/{id}/copies-now` |
| Own certificates of a team | CRUD `/certificates`. A domain uses one through its `certificate_id`. One that also names the dashboard needs `settings.update` |
| When domains must be renewed | `GET /domain-registrations` · `PUT /teams/{id}/domain-registrations` |
| Deploys | `GET /deploys` · `POST /services/{id}/deploys` · `POST /services/{id}/apply-env` (new env vars for the live version, without a build) · `POST /environments/{id}/deploys` · `POST /environments/{id}/stop` and `/start` · `GET /deploys/{id}` · `GET /deploys/{id}/logs` (live) · `POST /deploys/{id}/cancel` · `POST /deploys/{id}/rollback` · `POST /services/{id}/resume` · `GET /services/{id}/deploy-wait` · `PUT /services/{id}/deploy-wait` · `GET` and `PUT /services/{id}/deploy-after` (which apps go live before this one) · `GET` and `PUT /services/{id}/git-poll` (looks for new commits without a webhook) · `GET`, `POST` and `DELETE /services/{id}/deploy-key` (an SSH key for one private repository) · `POST /services/{id}/deploy-key/forget-server` · `POST /services/{id}/upload` |
| Previews | `GET /services/{id}/previews` · `GET` `PATCH /services/{id}/previews/settings` · `POST /previews/{id}/approve` · `POST /previews/{id}/close` |
| Databases | `POST /databases/{id}/password` · `POST /databases/{id}/public-access` · `GET /databases/{id}/connection` · `POST /databases/{id}/folders` (gives an app the folder of a SQLite database) · `POST /databases/{id}/apps` and `DELETE /databases/{id}/apps/{item}` (connects an app, which then gets the address and password as env vars, and disconnects it) |
| Backups | `GET /at-risk` · CRUD `/backup-stores` · `POST /backup-stores/{id}/check` · CRUD `/backup-plans` · `GET /backups` · `POST /backups` · `POST /backups/{id}/restore` · `POST /backups/{id}/verify` · `GET /backups/{id}/download` · `POST /databases/{id}/backup-from-file` · `part` in a backup or plan names one database inside a Compose project |
| Templates | `GET /templates` · `GET /templates/{slug}` · `GET /templates/{slug}/memory` · `POST /templates/{slug}/install` · `POST /services/{id}/update` · `PUT /services/{id}/registries` |
| A team's own templates | `GET POST /team-templates` · `GET PUT DELETE /team-templates/{id}`. `GET /templates/{slug}` and its `install` take their ID too |
| Git and connections | CRUD `/connections` · `GET /connections/{id}/repos` · `GET /connections/{id}/branches?repo=` · `GET /services/{id}/github-workflow` · `GET /git/build-place` · `GET /git/github/new` · `POST /git/github/finish` · `GET /providers` |
| Servers | CRUD `/servers` · `POST /servers/{id}/check` · `POST /servers/{id}/trust-new-key` · `POST /servers/create-in-cloud` · `GET /servers/{id}/usage` · `/usage/history` · `/containers` · `/images` · `/terminal` (WebSocket) · `GET` and `PUT /servers/{id}/terminal-access` · `GET /servers/{id}/safety` · `POST /servers/{id}/safety/look` · `/changes` · `GET /servers/{id}/safety/images` · `POST /servers/{id}/safety/images/scan` |
| The server that receives the visitors of another one | `GET, PUT /servers/{id}/front` |
| Sandboxes | `GET` and `POST /sandboxes` · `GET` and `DELETE /sandboxes/{id}` · `POST /sandboxes/{id}/commands`, `/files` and `/files/read` · `GET /sandboxes/{id}/runs` · `GET /sandboxes/{id}/runs/{run}?wait=20` · `GET` and `PUT /sandbox-settings` |
| Notifications | CRUD `/notification-targets` · `POST /notification-targets/{id}/test` · `GET /alerts` |
| Programs outside Podnest | `GET` and `POST /outside-sites` · `PATCH` and `DELETE /outside-sites/{id}` (a domain that leads to an address of another machine, only for an Owner of the install. The list says in `active` whether visitors get in, and in `problem` why not) |
| Status pages | CRUD `/status-pages` · `POST /status-pages/{id}/notes` · `PUT` and `DELETE /status-pages/{id}/notes/{note}` · `GET /status/{id}`, which everyone can read without signing in while the page is on |
| Import | `POST /imports/dokploy` · `POST /imports/coolify` · `GET /imports/{id}` |
| Podnest itself | `GET /settings` · `PATCH /settings` · CRUD `/sign-in-providers` · `GET` and `PUT /account-mail` · `GET /branding` · `GET /branding/logo` · `GET /system/health` · `GET /system/features` (what this version leaves out) · `GET /system/version` · `POST /system/update` · `GET` and `PUT /system/dashboard-addresses` (which IP addresses can open the dashboard; webhooks, deploy hooks, public status pages and the login gate stay open) · `GET /system/domains` · `GET /system/domains/check` · `POST /system/domains` · `GET /system/doctor` |

`GET /providers` describes every integration and the fields it needs, so the dashboard builds each
form by itself. Adding an integration needs no dashboard work.

**From outside, checked by their own signature or token:** `POST /hooks/github`,
`POST /hooks/git/{connection}`, `POST /hooks/deploy/{token}`, `POST /hooks/build/{deploy}`, with
`/start` and `/failed` below it.

**For the login gate:** Caddy asks `GET /gate/check` before each request to a gated app. The visitor's
browser goes through `GET /gate/start` at the dashboard and `GET /gate/enter` at the app.

**For the address of one deploy** (`url` of a deploy): Caddy also asks `GET /gate/check`, which says
where the deploy runs. If it does not answer there, Caddy asks `GET /gate/waking`, which wakes it up
and sends the page that a visitor sees meanwhile. While an app has a password, IP rules or maintenance
in its site rules, or is stopped, nobody gets to its deploys this way. The same goes while it is taken
back together with its database, and after that until automatic deploys are resumed.

## Signing in

- **Password:** `POST /sign-in` answers 200 with the session cookie. If the person uses two-factor
  codes, it answers 202 with a `ticket` and no cookie. Send the ticket with a code, or a recovery
  code, to `POST /sign-in/two-factor` within 5 minutes. Each code works once.
- **Passkey:** `POST /sign-in/passkey/start` gives a challenge for `navigator.credentials.get`. Send
  the answer to `POST /sign-in/passkey` within 5 minutes. No two-factor code is asked for, because
  the device has already checked a finger, a face or a PIN.
- **Two-factor codes:** `POST /me/two-factor` gives the secret and changes nothing. They are on after
  `POST /me/two-factor/confirm` with a first code, which also gives 10 recovery codes and ends
  the person's other sessions.
- **A team that requires codes:** `PUT /teams/{id}/two-factor` with `required`. It needs `teams.update`
  and `sso.update`, and an Owner who has codes. Whoever has none still signs in, but reaches nothing
  of the team until they set them up: its things answer 404, its apps behind the login page stay
  closed, and their API keys for it answer 401. `GET /me` says so with `needs_two_factor`. The company
  login then asks for a code too, at `/sign-in#ticket=…`. A passkey still needs none. Tokens that
  belong to no person, such as those for SCIM and deploy hooks, go on. Switching it on ends the
  sessions of everyone who has codes.
- **Forgotten password:** `GET /sign-in/forgot-password` says whether Podnest can send a link.
  `POST /sign-in/forgot-password` with an `email` always answers 202, whether or not there is an
  account. The link leads to `/sign-in/new-password#ticket=…`, and the ticket goes with the new `password` to
  `POST /sign-in/new-password`. It works once, for 30 minutes, ends all sessions and signs nobody in.
  So a two-factor code is still asked for. Accounts that a company manages get no link.
- **Your own name and email:** `PATCH /me` changes the name. `POST /me/email` sends a code to the new
  address and gives a `ticket`. It needs a sign-in from the last 10 minutes. The ticket and the code
  go to `POST /me/email/confirm` within 15 minutes.
- **Deleting an account:** `DELETE /me` deletes one's own, and `DELETE /people/{user_id}` one that is
  in no team, as listed by `GET /people/without-team`. The second needs every right in the first
  team. Both need a sign-in from the last 10 minutes and cannot be undone. They are refused for the
  last Owner of a team and for accounts that a company manages. The history keeps what the person
  did, and the event of the deletion keeps their name and email.
- **Joining with a company login:** `join_role_id` of a company login is the role of people who sign
  in there for the first time without an invite. It is empty at first, so they need one. Only an
  email counts that the provider has checked, of one of its domains, and that has no account here.
  It cannot be a role with every right, or a domain of a public mail service.
- **Helping somebody who cannot sign in:** `POST /people/{user_id}/password-link` gives a link for a
  new password, which works once, for a day. `POST /people/{user_id}/reset-two-factor` switches off
  the codes and removes the passkeys. Both need every right in the first team and in each team of
  that person, and a sign-in from the last 10 minutes. They are refused for Owners and for accounts
  that a company manages.
- **Invites by email:** `POST /invites` with `send_email` also sends the link to the person. It needs
  `PUT /account-mail` and a domain for the dashboard. `GET /invites?expired=true` also lists those
  whose link is too old.
- **How long a sign-in lasts:** `GET` and `PUT /sign-in-days` with `days`: 1, 7, 30 (the usual) or
  90, for the whole install. A shorter time also counts for who is signed in now.
- **Keys of a team:** `POST /api-keys/for-team` makes a key that belongs to no person. Its `user_id` is
  empty, and it goes on working when its maker leaves. It needs every right in the team and a sign-in
  from the last 10 minutes. Nobody can change it afterwards.
- **Who sends these emails:** `PUT /account-mail` with the `target_id` of a notification target of the
  first team, of the kind `email` or `resend`, and its `mark` from `GET /account-mail`, which also
  shows where it sends emails. It needs every right in the first team. If the settings of that target
  change, nothing is sent until somebody looks at it and chooses it again.
- **Google, GitHub and others:** `GET /sign-in/providers` gives the buttons to show. Send the browser
  to `/sign-in/with/{provider}/start`. It comes back signed in at `/`. If a two-factor code is
  needed, it comes back at `/sign-in#ticket=…`, and the ticket goes to `POST /sign-in/two-factor`.
  Otherwise it comes back at `/sign-in?problem=…`:

  | `problem` | What happened |
  |---|---|
  | `off` | Nobody can sign in with this provider here |
  | `unavailable` | The provider cannot be reached, or its settings are wrong |
  | `too_many` | Too many tries |
  | `expired` | It took too long, was used already or began in another browser |
  | `refused` | The person or the provider said no |
  | `unknown` | No person here has connected this account |
  | `taken` | The account belongs to another person here |
  | `invite` | The invite was used, taken back or is too old |
  | `has_account` | The invited person has an account here already |
  | `company_login_needed` | The person's team allows only company login |

- **Joining with such an account:** `POST /sign-in/invite/with` with the `token` of the invite link,
  the `provider` and the person's `name` gives a `url` to send the browser to. It is for people
  without an account here. The new account gets the email of the invite, whatever email the provider
  knows, and has no password. It comes back signed in at `/`, or at `/sign-in?problem=…`.
- **Connecting such an account:** `POST /me/linked-accounts` with `{"provider": "google"}` gives a
  `url` to send the browser to. It needs a sign-in from the last 10 minutes. An email is never
  enough to connect an account, also not one that the provider has checked.
- **Setting the providers up:** `PUT /sign-in-providers/{provider}` needs every right in the first
  team. `GET /providers` names the settings of each. `GET /sign-in-providers` also gives the
  `callback_url` to register at the provider. If anything but the secret changes, people have to
  connect their accounts again.
- **Only company login:** if a team allows nothing else, its people cannot sign in with a password, a
  passkey or an account at one of these providers. Owners of that team still can, so that they can
  repair a company login that is broken.

## Permissions

Named `<thing>.<verb>`, such as `deploys.create`. The built-in roles are lists of these:

| Role | Permissions |
|---|---|
| Member | `*.read`, `logs.read`, `deploys.create`, `deploys.rollback`, `services.restart` |
| Admin | Member, plus create, change and delete for projects, environments, services, env vars, domains, volumes, databases, backups, members and invites, and `plans.approve` |
| Owner | Everything, including `settings.*`, `servers.*` (with `servers.run`: commands on a server itself, only from the first team), `roles.*`, `sso.*` and other owners |

`servers.host_network` and `servers.database_addresses` (which addresses reach an open database) count
only if a role or key names them or has `*`, never through `servers.*`.

`servers.run` makes someone root on the servers. An own role with `servers.*` has it too, and so has
a normal API key of the first team's Owner, which does not ask before it acts. On the
server Podnest runs on, only a role with all permissions may make, change or start a scheduled job of
the server itself. A scheduled job in a database needs
`databases.update` as well as `services.update`.
The log of a database needs `databases.update` as well as `logs.read`, because failed queries put data into
it, and an AI cannot read it.

A role for one environment also opens its project: its name, and a map with only that environment.
Everything else of the project stays closed. Who may create services or databases somewhere in a team
sees the names of the servers the team can use, without their addresses.

`*.read` never includes secret values, for any role. Approving a plan needs `plans.approve` and the
permission for the change itself.

A plan never holds the new value of an env var. `POST /plans/{id}/reveal` shows it to a signed-in person
who may approve that plan, never to a key or an AI, and writes that down without the value.
