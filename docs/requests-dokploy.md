# What Dokploy users ask for, checked against Podnest

Made on 1 January 2027 from **all 2,575 issues** (open and closed) and the list of **595 discussions** of
[Dokploy](https://github.com/Dokploy/dokploy). Of most issues the title and the start of the text were read, and the full text
where it mattered. 43 discussions were opened. Podnest was read at `main` de33b9ec, and every find was checked in the code.

**148 finds.** Votes are added up over all issues that ask the same. "Seen in code" means found by reading, not by running it. "Tried"
says what was run. Only ideas were taken, no code.

Size: S is under two hours, M half a day, L more. "For everybody" says whether it changes what runs in every install. A new feature that
does waits on its branch until the beta is out. A fix of a bug does not have to, but needs the full check.

"Find 2" and similar inside a text means another find of the same topic.

## All finds

**1. Bugs: data that can be lost**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| D1 | PostgreSQL with an own image can lose all data at the next restart | 3 | M | no |
| D2 | MariaDB: a backup with a file of more than 8 MB in one row cannot be restored, and the restore empties the database | 0 | S | yes |
| D3 | A good PostgreSQL backup is called broken, and cannot be restored on a new server, once the database has a second user | 0 | M | yes |
| D4 | A Compose project's stop_grace_period is ignored: everything is killed after 10 seconds | 9 | S | no |
| D5 | Databases get only 10 seconds when the server restarts or Docker is updated | 9 | S | check |
| D6 | Start command never gets the stop signal, so apps are killed hard | 0 | S | yes |
| D7 | A second database in the same server is never backed up, and nobody says so | 1 | M | check |
| D8 | A MySQL or MariaDB backup with a view or trigger does not fit into a database with another username | 2 | S | check |
| D9 | A restore of PostgreSQL forgets the settings of the database | 0 | S | check |
| D10 | Large PostgreSQL queries and vector indexes fail: "No space left on device" | 4 | S | check |
| D11 | Changing the hour of a backup plan starts a backup at once, and takes the app offline | 0 | S | check |

**2. Bugs: deploys, builds and Compose**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| D12 | Deleting an app during its build leaves the build running | 0 | S | no |
| D13 | Two services that share one built image: the second is downloaded instead | 0 | S | no |
| D14 | A file deleted from the repository stays in the project for ever | 0 | S | yes |
| D15 | UDP ports of Compose projects and one-click services are never opened, and nobody is told | 0 | M | yes |
| D16 | A Compose file in a folder cannot use the folder above it | 9 | M | no |
| D17 | Values in `.env` and `env_file` that use other values stay as written | 1 | S | yes |
| D18 | `build: target`, `secrets` and other usual build keys are refused | 8 | S | no |
| D19 | An optional `depends_on` and services in a profile | 4 | S | check |
| D20 | Repositories that use SHA-256 cannot be deployed at all | 0 | S | no |
| D21 | Script in a config file cannot be started | 2 | S | yes |
| D22 | A Compose service with two ports gets one free address for both, so one page cannot be reached | 0 | S | no |
| D23 | A Compose domain goes to the wrong service when two services have the same port, without any hint | 0 | S | no |
| D24 | "Only for this domain" of a Compose page is ignored if it has a capital letter or a typing error | 0 | S | no |

**3. Bugs: domains**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| D25 | A server that was added by its private address tells people to put that private address into their DNS | 4 | S | no |
| D26 | An app on a second server shows an address that never works | 1 | S | no |
| D27 | An old AAAA record is never pointed out, and blocks the certificate | 0 | S | no |
| D28 | Cloudflare on "Flexible" gives an endless redirect, and Podnest says "Live" | 0 | S | check |
| D29 | Adding a domain can start a redirect circle that the other order refuses | 0 | S | no |
| D30 | A domain behind a CDN with more than 8 addresses never goes live | 0 | S | no |
| D31 | For .co.uk, .com.br, .co.in and others, the DNS name to copy is wrong and www is not offered | 0 | S | no |
| D32 | Networks ignore a server whose network card takes smaller packets | 7 | S to M | no |

**4. Bugs: Git and previews**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| D33 | A pull request whose target branch is changed gets no preview | 0 | S | no |
| D34 | The result of a preview cannot be a required check at GitHub | 9 | S | no |
| D35 | The config files of an app are missing in its previews | 1 | M | no |
| D36 | Pull request number 11 gets no preview and nobody learns why | 0 | S | no |
| D37 | A repository that was renamed at GitHub stops deploying, and the message misleads | 0 | S | no |
| D38 | No preview for apps that a pull request does not touch | 9 | M | check |
| D39 | GitHub Enterprise Cloud at ghe.com gets the wrong API address | 1 | S | no |

**5. Bugs: servers, updates and people**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| D40 | An update that fails while it copies the database leaves Podnest switched off | 0 | S to M | no |
| D41 | One failed automatic update switches automatic updates off for ever, also for the version with the fix | 1 | M | check |
| D42 | An app on several servers shows wrong usage, and huge traffic that never happened | 2 | M | no |
| D43 | A server that is gone for good can never be removed if something moved away from it | 0 | S | no |
| D44 | "Runs here" leaves out copies of apps | 1 | S | no |
| D45 | Setting up another server may restart its other programs | 0 | S | check |
| D46 | A role for only one environment cannot open its project | 0 | M | no |
| D47 | A member of one project gets no choice of server, and no private Git connection | 1 | M | no |
| D48 | A status page cannot be changed through the API after one of its apps is deleted | 0 | S | no |

**6. Bugs: dashboard, logs and messages**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| D49 | A pasted .env value that begins with # is saved empty, without a word | 1 | S | no |
| D50 | From an app in staging, the path at the top leads to production | 6 | S | no |
| D51 | The address of a copied app ignores the name typed for it | 12 | S | no |
| D52 | An app that crashes again and again still says "Live" | 5 | M | no |
| D53 | A stopped app counts as "Live" on the map and the project card | 0 | S | no |
| D54 | Typed changes are lost without a question | 1 | M | yes |
| D55 | Unsaved changes in the settings disappear when something else changes | 8 | S to M | no |
| D56 | Search can hide the exact name | 0 | S | no |
| D57 | Emails have no Message-ID, and greet with a container's name | 1 | S | yes |
| D58 | The terminal has no key to copy, and dark text is hard to read | 1 | S | yes |
| D59 | The live log's time filter promises more than it has | 1 | S | no |
| D60 | The docs say that crash alerts need a switch | 2 | S | no |

**7. Wanted features**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| D61 | Several copies of a service in a Compose project | 57 | L | yes |
| D62 | A command after going live | 43 | M | no |
| D63 | Previews of apps that run a ready image | 28 | L | no |
| D64 | Commit, address and branch as env vars in Compose projects | 27 | M | yes |
| D65 | A certificate over DNS for a normal domain | 25 | M | no |
| D66 | Deploy hooks that say which image tag, commit and message | 25 | M | no |
| D67 | See at a glance which app uses the memory and the processor | 23 | M | no |
| D68 | Preview only when a person asks: a label, a button or the API | 23 | M | no |
| D69 | Variables that use other variables | 21 | L | no |
| D70 | One domain for several apps, by path | 16 | L | yes |
| D71 | Who owns the files of a volume | 15 | M | no |
| D72 | Env vars only for previews, and values that hold the preview's own address | 14 | M | no |
| D73 | Ubuntu 26.04 and Debian 13 are refused | 12 | S | no |
| D74 | Volumes on a network disk (NFS, SMB) | 11 | S | no |
| D75 | One password or login for a whole environment or project | 9 | M | no |
| D76 | Open a database on your own computer without an app | 9 | S | no |
| D77 | More in the file browser of an app | 8 | M | no |
| D78 | Hear about a new version of Podnest | 8 | M | yes |
| D79 | Put projects in an order | 8 | S | no |
| D80 | Behind another web server or CDN | 7 | M | no |
| D81 | Start and stop all apps of an environment | 7 | M | no |
| D82 | A default memory and processor limit for new apps | 7 | M | no |
| D83 | Choose the server that new apps get by default | 6 | S | no |
| D84 | Send an invite by email | 6 | M | no |
| D85 | Show a Compose project's volumes, and empty them | 6 | S | no |
| D86 | Pick an image from a connected registry | 6 | M | no |
| D87 | Empty a database with one button | 6 | M | no |
| D88 | Apps do not see the address of IPv6 visitors | 5 | M | yes |
| D89 | Stop a scheduled job that runs | 5 | M | no |
| D90 | Open a port only on one address, such as the VPN's | 5 | M | no |
| D91 | Git through a web proxy | 5 | L | no |
| D92 | An owner can help a member who forgot the password or lost the phone | 4 | M | no |
| D93 | Paste an updated .env over the old one | 4 | M | no |
| D94 | Let only some IP addresses reach an open database | 4 | L | no |
| D95 | MongoDB as a replica set of one server | 4 | M | no |
| D96 | Let's Encrypt is the only source of certificates, although a second one is written already | 4 | S to M | no |
| D97 | Take Podnest off a server when it is removed | 4 | S | no |
| D98 | MCP by address, for ChatGPT and claude.ai | 3 | L | no |
| D99 | Keys for programs that belong to no person | 3 | L | no |
| D100 | Tell people which env vars a project expects | 3 | M | no |
| D101 | Files and patches for a Compose project from Git | 2 | M | no |
| D102 | A scheduled job in its own copy of the app | 2 | L | no |
| D103 | Switch a domain off without deleting it | 1 | M | no |
| D104 | The app inside speaks only HTTPS | 1 | M | no |
| D105 | Backups of files are not compressed | 1 | M | yes |
| D106 | Two logins for the same registry in one Compose project | 1 | M | no |
| D107 | Plain HTTP for old devices | 1 | M | no |
| D108 | Stop a backup that runs | 1 | M | no |
| D109 | Backup places with an own certificate | 0 | S | no |
| D110 | Use a domain although the DNS check says no | 0 | M | no |
| D111 | Show the webhook address, and create the webhook | 0 | S | no |
| D112 | A way to switch off deploys on a push | 0 | M | no |
| D113 | Choose a build server for one Compose project | 0 | S to M | no |
| D114 | More than one Compose file | 0 | L | no |
| D115 | All scheduled jobs on one page | 0 | M | no |
| D116 | Move everything from one server to another | 0 | M | no |
| D117 | Copy an app to another server | 0 | M | no |
| D118 | One API key for several teams | 0 | L | no |
| D119 | OCI Vault as a place for secrets | 0 | M | no |

**8. Small improvements**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| D120 | A Dockerfile with `ARG NEXT_PUBLIC_…` gets an empty value, without a word | 11 | S | check |
| D121 | The name of the GitHub app is the same for each connection | 11 | S | no |
| D122 | Permission boxes miss connections, notifications and more | 4 | S | no |
| D123 | Normal lines look like errors when a program writes to stderr | 4 | S | yes |
| D124 | Show swap on a server | 4 | S | no |
| D125 | GitHub's own "View deployment" button | 2 | M | no |
| D126 | The message "was deployed" does not say where | 2 | S | yes |
| D127 | Choose vector search or maps instead of typing an image | 2 | S | no |
| D128 | Own address for Telegram | 1 | S | no |
| D129 | A downloaded PostgreSQL backup looks broken | 1 | S | no |
| D130 | The projects page does not say which team a project belongs to | 1 | S | no |
| D131 | Two-factor entries all have the same name | 1 | S | no |
| D132 | Find requests of a time | 1 | M | no |
| D133 | Name a role in Discord when something breaks | 1 | S | no |
| D134 | The list of one-click services draws all 782 cards at each letter | 1 | S | no |
| D135 | An app is offline until its files are uploaded, not only until they are copied | 0 | M | yes |
| D136 | Call an address after a good backup | 0 | S to M | no |
| D137 | Previews for stacked pull requests | 0 | S | yes |
| D138 | Visit opens the free address, also if the app has its own domain | 0 | S | no |
| D139 | Give a deploy started by API its own title | 0 | S | no |
| D140 | Setup does not ask for the team's name | 0 | S | check |
| D141 | The menu shows pages a person has no right to | 0 | M | no |
| D142 | A direct button for company login | 0 | M | no |
| D143 | Start command fails on images without a shell | 0 | M | no |
| D144 | Choose how long a sign-in lasts | 0 | S | no |
| D145 | Own headers for an AI provider | 0 | S | no |
| D146 | When the sign-in has ended, saving only says "Please sign in." | 0 | S | yes |
| D147 | Install the dashboard as an app on a phone | 0 | S | no |
| D148 | The Tab key in the Compose editor | 0 | S | yes |

## 1. Bugs: data that can be lost

### D1. PostgreSQL with an own image can lose all data at the next restart
- Kind: bug of ours (seen in code; the Docker part was tried and the data was gone)
- Links: [#6292](https://github.com/Dokploy/dokploy/issues/6292) (+0), [#3017](https://github.com/Dokploy/dokploy/issues/3017) (+3), [#4717](https://github.com/Dokploy/dokploy/issues/4717) (+0), [#3883](https://github.com/Dokploy/dokploy/issues/3883) (+0). Sum 3
- Podnest today: the folder of the volume comes only from the field `version`, never from the image: `data_folder(&db.version)`,
  crates/integrations/src/databases/postgres.rs:232-238 and :308. The image is swapped in later
  (crates/engine/src/databases/mod.rs, `container`, `Image::set`). Two ways in:
  1. New database, version left at the default 18, "Own image" `postgis/postgis:17-3.5` (the very example in
     dashboard/src/areas/databases/LimitFields.tsx). Or the image is changed like this later in Settings.
  2. Import from Dokploy of `pgvector/pgvector:pg17`: version becomes `pg17` (crates/api/src/routes/imports/dokploy/describe.rs:529-532,
     its test at describe/tests.rs:243 expects it). `pg17` does not start with a digit, so `data_folder` takes the folder of 18.
  The volume is then at `/var/lib/postgresql`, but the image of 17 keeps its data in `/var/lib/postgresql/data`, for which Docker makes
  a volume without a name. `remove` deletes that one (`.v(true)`, crates/engine/src/host/local.rs:391-392). Every new memory limit,
  password, setting, TLS change or press of Restart replaces the container, so the database comes back empty. The marker file
  `.podnest` is in the named volume, so the check in databases/volume.rs says all is well. Tried with pgvector:pg17: table gone, marker there.
  The other way round (version 17, image of 18) the data folder is wrong too.
- Do: after the image is on the server, read its `PGDATA`, `PG_MAJOR` and `VOLUME` (docker inspect) and refuse to start, before the old
  container goes, if its data would not be inside the mounted folder. Say which version fits. Also take the number from tags like `pg17`,
  `17-3.5`, `latest-pg17`, `0.8.7-pg18` in the form and in both imports. Databases that already run this way need a warning and a
  copy of the data BEFORE their next restart: never just move the mount.
- Size: M
- Files: crates/integrations/src/databases/postgres.rs, crates/engine/src/databases/{mod,download,volume}.rs, crates/engine/src/host/local.rs,
  crates/actions/src/areas/databases/{input,mod}.rs, crates/api/src/routes/imports/{dokploy,coolify}/describe.rs
- Test: for (version, image) = (18, pgvector:pg17), (pg17, pgvector:pg17), (17, pgvector:pg18): create, add a row, change the memory limit.
  Either the row is still there, or the start was refused with a reason. Official images as before.
- Changes what runs for everybody: no, only own images and imports. The official path must stay byte for byte the same.
- Same files as: D3, D5, D9, D10

### D2. MariaDB: a backup with a file of more than 8 MB in one row cannot be restored, and the restore empties the database
- Kind: bug of ours (seen in code; tried, fails). MySQL: the same from 32 MB on
- Links: [#4941](https://github.com/Dokploy/dokploy/issues/4941) (+0), same limit when dumping
- Podnest today: the copy is made with `--hex-blob`, which doubles each BLOB (`copy`, crates/integrations/src/databases/mysql.rs:134-140). MariaDB
  takes at most 16 MB in one command, MySQL 64 MB, and Podnest does not raise it (mariadb.rs:29 `options`, mysql.rs:39). Tried with the same
  commands: MariaDB 11.8 with a 9 MB row: dump "ok", restore `ERROR 2006 Server has gone away`, 0 rows. MySQL 8.4 with 35 MB: `ERROR 1153`, 0 rows.
  `restore` first tests the file, then drops the database, then loads (mysql.rs:312-328). So it fails after the old data is gone. The
  "data from right before" that Podnest puts back has the same row and fails too (`put_back`, crates/engine/src/backups/restore.rs).
  The check after each backup should catch it, but then the person has no good backup at all. Updates to a new version fail too.
  Databases inside Compose projects have the same fault (inside/mysql.sh, `load`), and there Podnest does not choose the server's options.
- Do: start both with `--max-allowed-packet=1G` (only a limit, takes no memory until used; a person's own value still wins) and give the
  same to the client and the dump program. In Compose, raise it with `SET GLOBAL` as root before loading and put it back after.
  Also load into a spare database first, or at least test the largest row against the limit before the DROP.
- Size: S for the limit, M with the spare database
- Files: crates/integrations/src/databases/{mysql,mariadb}.rs, inside/mysql.sh
- Test: a 12 MB random BLOB in MariaDB and 40 MB in MySQL: dump, restore, same checksum. Also in a Compose project.
- Changes what runs for everybody: yes, a new start option for MySQL and MariaDB. `made_from` does not hold `options` of the engine, so running ones
  only get it at their next restart: then the restore must set it itself (root without a password works from inside the container).
- Same files as: D8

### D3. A good PostgreSQL backup is called broken, and cannot be restored on a new server, once the database has a second user
- Kind: bug of ours (seen in code; tried, fails)
- Links: no issue with exactly this; near [#1730](https://github.com/Dokploy/dokploy/issues/1730) (+0), [#2569](https://github.com/Dokploy/dokploy/issues/2569) (+0), [#3191](https://github.com/Dokploy/dokploy/issues/3191) (+3). Dokploy avoids it with `--no-acl`
- Podnest today: `DUMP` is a plain `pg_dump --format=custom` with all rights in it (postgres.rs:150-151). `RESTORE` runs
  `pg_restore ... --no-owner --exit-on-error` without `--no-acl` (postgres.rs:28-44). Input: `CREATE ROLE readonly; GRANT SELECT ON m TO readonly`
  (usual for Metabase or Grafana), or `ALTER DEFAULT PRIVILEGES ... TO readonly`. The check loads the copy into an empty server that has no
  such role, so it ends with `role "readonly" does not exist`. The person reads "Check failed. Do not rely on this backup", the team gets an
  alert, and "Bring back a lost server", restore into another service and copies for previews fail in the same way.
  The import of files (postgres.rs:76-77) and databases in Compose projects (inside/postgres.sh, `begin | prepare`) already handle it.
- Do: in `RESTORE`, make missing roles first without login, from
  `pg_restore --list`/the script of the archive, or go on after errors that are only about a missing role, as `IMPORT` does.
  Do not simply use `--no-acl`: on the same server the readers would silently lose their rights.
- Size: M
- Files: crates/integrations/src/databases/postgres.rs
- Test: role + GRANT + default privileges + a row policy for the role; dump; `restore` in an empty server works and has all rows; `restore` on the
  same server keeps the rights of the reader.
- Changes what runs for everybody: yes, the restore and check of every PostgreSQL. Needs the full backup tests.
- Same files as: D1, D9, D10

### D4. A Compose project's stop_grace_period is ignored: everything is killed after 10 seconds
- Kind: bug of ours (seen in code)
- Links: [#1896](https://github.com/Dokploy/dokploy/issues/1896) (+9, databases damaged by a stop that is too short). Found while checking it
- Podnest today: the file is read and kept (`crates/actions/src/areas/compose/file.rs:724-726`) and given to the container
  (`crates/engine/src/compose/plan.rs:234`), and the docs list it as supported (`site/src/content/docs/compose/files.md:15`). But every stop
  calls `host.stop(name, Duration::from_secs(STOP_SECONDS.into()))` with a fixed 10 (`crates/engine/src/compose/run.rs:42` and `:286`).
  `LocalHost::stop` sends that as `t` (`host/local.rs:361-368`), which overrides the container's own time.
  Trigger: a project with a database and `stop_grace_period: 1m`; stop it, or deploy a change to it. It is killed after 10 seconds.
- Do: stop each container with its own time (from the version's `stop_seconds`, or read the container's `StopTimeout`), and 10 only without one.
- Size: S
- Files: `crates/engine/src/compose/run.rs`, perhaps `repair.rs` and `mod.rs` beside it; `host/mod.rs` if the state has to carry the time
- Test: `crates/engine/tests/compose.rs`: a container that needs 15 s after SIGTERM and then writes a file, with `stop_grace_period: 30s`.
  Stop the project: the file is there.
- Changes what runs for everybody: no. Only projects that name a time; they then stop more slowly, as asked.
- Same files as: D13, D61

### D5. Databases get only 10 seconds when the server restarts or Docker is updated
- Kind: bug of ours (seen in code; how often it hurts is not measured)
- Links: [#1896](https://github.com/Dokploy/dokploy/issues/1896) (+9), [#3236](https://github.com/Dokploy/dokploy/issues/3236) (+0), [#1603](https://github.com/Dokploy/dokploy/issues/1603) (+0) = +9
- Podnest today: "Databases write their data to the disk before they stop, which can take a while", so Podnest itself gives them 60 s
  (`crates/engine/src/databases/mod.rs:59-60`). At a reboot, or when apt updates Docker, Docker stops them, not Podnest. It uses the
  container's `stop_timeout`, which is only set from `extras.stop_seconds` (`crates/engine/src/host/local.rs:845`), and no database sets
  that (no `extras` in `crates/integrations/src/databases`). Docker's default is 10 s, then it kills. Podnest's own PostgreSQL has no
  `stop_grace_period` either (`install/server/compose.yml`, service `postgres`), while Caddy has one.
- Do: set `stop_seconds: 60` for every database container, and `stop_grace_period: 60s` for `podnest-postgres`.
- Size: S
- Files: `crates/engine/src/databases/mod.rs` (`container`), `install/server/compose.yml`
- Test: `crates/engine/tests/databases.rs`: after `apply`, `docker inspect -f '{{.Config.StopTimeout}}'` says 60, for each engine.
- Changes what runs for everybody: new containers only. **Do not add it to `made_from()`**, or every database restarts at the update. Running
  ones then get it at their next restart. `podnest-postgres` is started with `--no-recreate`, so it also keeps the old value until then.
- Same files as: D1

### D6. Start command never gets the stop signal, so apps are killed hard
- Kind: bug of ours (seen in code; the shell part was tried outside Podnest)
- Links: [#6431](https://github.com/Dokploy/dokploy/issues/6431) (+0), [#3131](https://github.com/Dokploy/dokploy/issues/3131) (+0), [#2227](https://github.com/Dokploy/dokploy/issues/2227) (+0), [#5433](https://github.com/Dokploy/dokploy/issues/5433) (+0)
- Podnest today: `crates/engine/src/deploy/mod.rs:552` runs every start command as `/bin/sh -c "<command>"`, and nothing adds `exec`. The shell stays process 1 and ignores the stop signal. Tried with dash (the shell of Debian and Ubuntu images) in an own process space: `sleep 6` and `true && sleep 6` both ignored the signal, `exec …` ended at once. Trigger: start command `node worker.js` on a Debian image, then deploy, stop or sleep. The app gets no signal, is killed after 10 s (or `stop_seconds`), and loses requests or jobs in progress. Shells of other images can differ.
- Do: put `exec` before a simple command (no `&&`, `;`, `|`, quotes that hide them, or leading `NAME=value`). For a chain, tell the person beside the field to write `exec` before the last program. `init` alone is no fix: it ends the shell, not the app, in good order.
- Size: S
- Files: `crates/engine/src/deploy/mod.rs`, hint in `dashboard/src/areas/projects/AppFields.tsx`, `site/src/content/docs/apps/settings.md`
- Test: real Docker, Debian image, start command that writes a line on SIGTERM: stopping takes under 2 s and the line is in the log. Also one chain and one `A=1 node x.js`, which must still start.
- Changes what runs for everybody: yes, apps with a start command, from their next deploy
- Same files as: D62, D112, D120, D143

### D7. A second database in the same server is never backed up, and nobody says so
- Kind: bug of ours (seen in code)
- Links: [#4186](https://github.com/Dokploy/dokploy/issues/4186) (+1), [#6037](https://github.com/Dokploy/dokploy/issues/6037) (+0), [#4914](https://github.com/Dokploy/dokploy/issues/4914) (+0). Sum 1
- Podnest today: a backup holds only `db.database` (postgres.rs `DUMP`, mysql.rs `copy`, mongodb.rs `READ_ALL --db`). With `CREATE DATABASE second`, which the owner's login may do in
  PostgreSQL and MongoDB, the docs still say "A backup is a full copy of a database", and the check passes. The program that lists what is left out exists (`left_out`) but
  is used only before a version update (crates/engine/src/backups/upgrade.rs:71, :160).
- Do: run `left_out` after each backup and show on the backup and the plan: "Not in it: the database second, the user reader". Tell the team once.
  Backing up all of them is a later step.
- Size: M
- Files: crates/engine/src/backups/make.rs, crates/api/src/routes/backups/mod.rs, dashboard/src/areas/backups/{Copies,words}, site docs backups.md
- Test: make a second database, back up, the answer of the API names it. With only the usual one it is empty.
- Changes what runs for everybody: one short query after each database backup; a failure of it must not fail the backup
- Same files as: D108, D135, D136

### D8. A MySQL or MariaDB backup with a view or trigger does not fit into a database with another username
- Kind: bug of ours (seen in code; tried with MySQL 8.4, fails)
- Links: [#6198](https://github.com/Dokploy/dokploy/issues/6198) (+2), [#6035](https://github.com/Dokploy/dokploy/issues/6035) (+0), [#6568](https://github.com/Dokploy/dokploy/issues/6568) (+0). Sum 2 (restore from production into a test database)
- Podnest today: the copy says who made each view, trigger and routine (`DEFINER=shop@%`). `restore` loads that as it is (mysql.rs:312-328). If the other database's user has
  another name: `ERROR 1227 Access denied; you need SUPER or SET_ANY_DEFINER`. Nothing is lost, because Podnest tries it in a container first, but the message only speaks of kind,
  version and database name (crates/engine/src/backups/verify.rs, `try_for`). The import of files already takes these names out (`WITHOUT_ITS_SERVER`, mysql.rs).
- Do: use the same `sed` for the DEFINER part in `restore`.
- Size: S
- Files: crates/integrations/src/databases/mysql.rs
- Test: user `shop` with a view and a trigger, restore into a database of user `app`, both work
- Changes what runs for everybody: restores of MySQL and MariaDB. Rows that hold such text must stay as they are (a test for that exists)
- Same files as: D2

### D9. A restore of PostgreSQL forgets the settings of the database
- Kind: bug of ours (seen in code; tried)
- Links: no issue; found while checking [#3191](https://github.com/Dokploy/dokploy/issues/3191)
- Podnest today: `RESTORE` makes a new database, drops the old one and renames (postgres.rs:28-44). What was set with `ALTER DATABASE app SET ...` belongs to the old one
  and is not in the copy. Tried: `timezone` was Asia/Kolkata before and Etc/UTC after a restore into the same database, without a word. `search_path` set this way
  breaks the app. Podnest knows about it: an update to a new version is refused for that reason (`LEFT_OUT`, postgres.rs, "settings from ALTER DATABASE").
- Do: before the drop, read `pg_db_role_setting` of the old database and set the same on the new one. inside/postgres.sh has the SQL for it.
- Size: S
- Files: crates/integrations/src/databases/postgres.rs
- Test: set `timezone` and `search_path` with ALTER DATABASE, back up, restore, both are still there
- Changes what runs for everybody: every PostgreSQL restore
- Same files as: D1, D3, D10

### D10. Large PostgreSQL queries and vector indexes fail: "No space left on device"
- Kind: bug of ours (seen in code; tried, fails)
- Links: [#3975](https://github.com/Dokploy/dokploy/issues/3975) (+0, 7 comments)
- Podnest today: no database sets `/dev/shm`, so each has Docker's 64 MB, whatever its memory limit (`..Default::default()` in postgres.rs `container`; nothing with `shm`
  in crates/integrations/src/databases or crates/engine/src/databases). Apps can set it (`shm_mb`, services/docker.rs:28), databases cannot. Tried with
  pgvector:pg18 and `maintenance_work_mem = 256MB`, which Podnest lets people set: `CREATE INDEX ... USING hnsw` ends with `could not resize shared
  memory segment ... No space left on device`. Big parallel joins fail the same way. People look for a full disk.
- Do: give PostgreSQL `shm_bytes` of a part of its memory limit, such as a quarter, at least 64 MB. `Extras::shm_bytes` is there already. No new field needed.
  It counts inside the memory limit, so it costs nothing until used.
- Size: S
- Files: crates/integrations/src/databases/postgres.rs (and `made_from` stays as it is, so nothing restarts because of the update)
- Test: `container()` with 2048 MB has 512 MB; with a real one: the index above with 256 MB works
- Changes what runs for everybody: PostgreSQL only, at its next restart
- Also asked as "PostgreSQL has only 64 MB of shared memory": [discussion 1538](https://github.com/Dokploy/dokploy/discussions/1538) (+3), [discussion 3380](https://github.com/Dokploy/dokploy/discussions/3380) (+1). Give PostgreSQL shared memory of a quarter of the database's memory, at least 64 MB. It uses nothing until it is needed, and counts in the memory limit. No new field needed.
- Same files as: D1, D3, D9

### D11. Changing the hour of a backup plan starts a backup at once, and takes the app offline
- Kind: bug of ours (seen in code)
- Links: near [#452](https://github.com/Dokploy/dokploy/issues/452) (+0), [#160](https://github.com/Dokploy/dokploy/issues/160) (+1)
- Podnest today: `is_due` asks for the first time of the schedule after the LAST BACKUP (crates/engine/src/backups/schedule.rs, `is_due`). Nothing
  saves when the plan changed (`ChangePlan::apply`, crates/actions/src/areas/backups/plans.rs). Input: daily at 03:00, last backup today 03:00.
  At 10:00 somebody changes it to 04:00. The next time after 03:00 is 04:00 today, which is over, so within 30 seconds a backup starts.
  The same when a plan is switched on again after a pause, or comes back with Undo. For an app, a Compose project or a one-click service
  the backup stops it while files are copied, up to an hour (crates/engine/src/backups/project.rs, `rest`), in the middle of the day.
  The docs say to plan it for a quiet hour.
- Do: save the time of the last change of schedule, zone or `enabled` (a `settings` row like `backups.keep:` needs no migration) and count from the later of
  the two in `is_due`. A time missed while Podnest was off must still run once.
- Size: S
- Files: crates/actions/src/areas/backups/plans.rs, crates/engine/src/backups/schedule.rs
- Test: with a set clock: last backup 03:00, change to 04:00 at 10:00, `start_due` makes nothing; the next day at 04:00 it makes one. Off for two weeks and on
  again: nothing at once. Podnest off over the time: one.
- Changes what runs for everybody: only after somebody changes a plan
- Same files as: D136

## 2. Bugs: deploys, builds and Compose

### D12. Deleting an app during its build leaves the build running
- Kind: bug of ours (seen in code)
- Links: [#3506](https://github.com/Dokploy/dokploy/issues/3506) (+0), related [#433](https://github.com/Dokploy/dokploy/issues/433) (+0), [#3722](https://github.com/Dokploy/dokploy/issues/3722) (+0), [#6365](https://github.com/Dokploy/dokploy/issues/6365) (+0)
- Podnest today: `move_services` (`crates/actions/src/areas/projects/mod.rs:335-366`) only sets `deleted_at` and asks for a repair. It does not cancel deploys or jobs. Cancelling by hand then gives "not found", because `find` uses `find_active` (`crates/actions/src/areas/deploys/mod.rs:575-580`). With the default of one build per server (`m0001_base.sql:201`), every other app waits for a build that nobody can stop. Trigger: start a long build, delete the app, its environment or its project, then deploy another app. Closing a preview does it right: `crates/actions/src/areas/previews/actions.rs:655-677`.
- Do: when services move to the bin, cancel their running deploys and their waiting or running deploy and switch jobs, as `close` does. Share that code. Not when they come back from the bin.
- Size: S
- Files: `crates/actions/src/areas/projects/mod.rs`, `crates/actions/src/areas/previews/actions.rs`
- Test: on both databases, delete an app, an environment and a project with a Building deploy: deploy and job are Canceled, and the next app's job can be claimed.
- Changes what runs for everybody: no, only builds of deleted apps
- Same files as: D35, D72, D137

### D13. Two services that share one built image: the second is downloaded instead
- Kind: bug of ours (seen in code)
- Links: [#3723](https://github.com/Dokploy/dokploy/issues/3723) (+0), [#3688](https://github.com/Dokploy/dokploy/issues/3688) (+0) (own images no longer usable because everything is pulled)
- Podnest today: `prepare.rs:208-219` handles every service without `build` by downloading its `image`. It never looks whether another service of the same file builds that name. Trigger: `web: { build: ., image: shop }` and `worker: { image: shop, command: worker }`, a very common pair. The deploy fails with "was not found". Docker Compose uses the image that `web` built.
- Do: before downloading, look for a service with `build` and the same `image`. Build it first and use its image for the others too (`settings.images[name]`; `plan.rs:86-90` must then prefer it also for a service without `build`, and `run.rs:156-176` must not try to download it again).
- Size: S
- Files: crates/engine/src/compose/{prepare,plan,run}.rs
- Test: `compose.rs`: the pair above, both run the same image ID, the registry is never asked; after the image is removed by hand, the message is "Please deploy it again".
- Changes what runs for everybody: no, such files fail today
- Same files as: D4, D15, D16, D18, D61, D64, D101, D113, D114

### D14. A file deleted from the repository stays in the project for ever
- Kind: bug of ours (seen in code, and the script was run: after version 2 without `conf.d/old.conf`, the file is still there)
- Links: [#945](https://github.com/Dokploy/dokploy/issues/945) (+0), [#1922](https://github.com/Dokploy/dokploy/issues/1922) (+0), [#4992](https://github.com/Dokploy/dokploy/issues/4992) (+0) (old settings or containers stay after a push)
- Podnest today: the script in `crates/engine/src/compose/files.rs:30-50` only copies new files into the volume, it deletes none. Trigger: `./conf.d:/etc/nginx/conf.d`, delete or rename `old.conf`, push. nginx still loads `old.conf` and may fail on the double setting. Going back to an older version also keeps files that only the newer one had.
- Do: `applied/` already knows what Podnest wrote. After copying, for each file in `applied/` that is not in `new/`: delete it in `files/` if it is unchanged since (`cmp`), and delete it in `applied/`. What the app wrote or changed stays. Paths that no service mounts any more should be left alone.
- Size: S
- Files: crates/engine/src/compose/files.rs, test in crates/engine/tests/compose.rs
- Test: extend `a_project_from_git_is_built_and_keeps_what_it_wrote`: a deleted file is gone, one the app changed stays, a rollback brings it back.
- Changes what runs for everybody: yes: at the next start of a project, leftovers from earlier versions go away. It deletes files, so it needs a careful review.
- Same files as: D16

### D15. UDP ports of Compose projects and one-click services are never opened, and nobody is told
- Kind: bug of ours (seen in code). "UDP ports are not supported" is in compose/index.md, but not in the log, the install page or one-click.md
- Links: no Dokploy issue, because it works there
- Podnest today: `PublishedPort::opens()` drops UDP (`file.rs:194-198`), `plan.rs:107-119` skips it and writes `udp: false`. The hint "Port … stays closed" uses the same list (`prepare.rs:107`, `file.rs:427`), so the log is silent. Apps do have UDP (`host/local.rs:814`, `host/check.rs:55`). Templates with a UDP port and a check result "ok": palworld, enshrouded, satisfactory, adguardhome, jitsi, livekit, syncthing, rustdesk, netbird, neko, oryx, rutorrent, sable, linedesk, anytype. Palworld has only UDP ports, so nobody can play on it. The start test did not notice, because it does not use these ports.
- Same lines, second fault: `plan.rs:116` keeps only the first server port of a container port, so `["8080:80", "9090:80"]` opens 8080 and silently not 9090.
- Do: carry `udp` into `Port`, compare container port and protocol, and open UDP under the same switch. Also UDP in the export (`compose_export/stacks.rs:456`) and in the list of taken ports. For a second server port of the same port, say so in the log or allow it in `host/check.rs`. If not before the beta: at least a log line and a note on the install page.
- Size: M (the log line alone: S)
- Files: crates/actions/src/areas/compose/file.rs, compose_export/stacks.rs; crates/engine/src/compose/{plan,prepare}.rs; server firewall code must be checked for UDP; docs
- Test: a project with `53:53/tcp`, `53:53/udp` and `open_ports` answers on both; without the switch the log names both; a unit test on `plan`.
- Changes what runs for everybody: yes, for projects with "Open its ports" on and UDP in the file: their next deploy opens that port. Include `udp` in the fingerprint only when it is set, or all projects restart.
- Same files as: D13, D16, D17, D18, D19, D61, D64, D101, D113, D114

### D16. A Compose file in a folder cannot use the folder above it
- Kind: bug of ours (seen in code)
- Links: [#5230](https://github.com/Dokploy/dokploy/issues/5230) (+9), [#5234](https://github.com/Dokploy/dokploy/issues/5234) (+0), [#5242](https://github.com/Dokploy/dokploy/issues/5242) (+0), [#5252](https://github.com/Dokploy/dokploy/issues/5252) (+0) = 9. They are about Dokploy's own break of this layout; the layout itself is what fails here
- Podnest today: `prepare.rs:86-87` makes the folder of the Compose file the project's top (`base`). Every path goes through `project_path`, which gives `None` for a leading `..` (`crates/actions/src/areas/compose/file.rs:1340-1356`, used by `inside` at 1284 for context, dockerfile, env_file, volumes). So a repository with `deploy/compose.yaml` and `build: { context: .. }`, or `env_file: ../.env`, or `dockerfile: ../docker/Dockerfile` in a context `./app`, is refused with "uses a path in build that is outside the project", although it stays inside the repository. The docs only say "from the project's own folder".
- Do: for Git, pass the Compose file's folder (relative to the repository's chosen folder) to `Project::read`, resolve paths from there, and keep them relative to the repository. Still refuse what leaves the repository. Dockerfile outside its context needs a second `--local=dockerfile`. Keep the stored paths of old versions readable: save the folder in `StackSettings`, empty for old ones, so nobody's fingerprint or `files` volume changes.
- Size: M
- Files: crates/actions/src/areas/compose/file.rs, stack.rs; crates/engine/src/compose/{prepare,version,files}.rs; crates/engine/src/build/dockerfile.rs; site/src/content/docs/compose/files.md
- Test: `compose.rs`: repository with `deploy/compose.yaml`, `context: ..`, `env_file: ../app.env`, `volumes: ['../conf:/conf:ro']` goes live; `../../x` is still refused; unit test that a link out of the repository is refused.
- Changes what runs for everybody: no, only files that are refused today (if old paths stay as they are)
- Same files as: D13, D14, D15, D17, D18, D19, D22, D24, D61, D64, D82, D101, D113, D114, D120

### D17. Values in `.env` and `env_file` that use other values stay as written
- Kind: bug of ours (seen in code)
- Links: [#726](https://github.com/Dokploy/dokploy/issues/726) (+0), [#2122](https://github.com/Dokploy/dokploy/issues/2122) (+1) (env files in Compose) = 1
- Podnest today: `read_env_file` (`file.rs:1396-1421`) goes line by line and never fills in `${…}`; `version.rs:81-87` and `env_of` (`version.rs:98-117`) use the result as it is. Trigger, in a repository's `.env`: `DB_USER=shop` and `DATABASE_URL=postgres://${DB_USER}:${DB_PASSWORD}@db/shop`. The container gets the literal text `${DB_USER}`. Docker Compose fills it in. Two smaller faults in the same function: a quoted value over several lines (a private key) keeps only its first line with the quote, and `KEY= # note` gives `# note` instead of nothing.
- Do: read quoted values over lines, and fill in `${NAME}` and `$NAME` with `fill` from earlier lines and the project's env vars, except in single quotes. Count against `MOST_FILLED_IN`. The env vars typed in Podnest keep their exact text.
- Size: S
- Files: crates/actions/src/areas/compose/file.rs, crates/engine/src/compose/version.rs, and the other callers (databases.rs, team_moves/versions.rs, compose_export/stacks.rs)
- Test: unit tests with the three inputs above, `'$x'` and `\$x`; one deploy from Git that prints the value.
- Changes what runs for everybody: yes, for projects whose env files hold a `$`: the value changes and that container restarts at its next start. Read old saved versions the old way, or accept it and say so in the release notes.
- Same files as: D15, D16, D18, D19, D61, D64, D114

### D18. `build: target`, `secrets` and other usual build keys are refused
- Kind: bug of ours (seen in code) for `target`, missing feature for the others
- Links: [#407](https://github.com/Dokploy/dokploy/issues/407) (+8), [#5167](https://github.com/Dokploy/dokploy/issues/5167) (+0), [#5850](https://github.com/Dokploy/dokploy/issues/5850) (+0) = 8
- Podnest today: `Reader::build` refuses every key but context, dockerfile and args ("has a build with target, which is not supported", `file.rs:768-808`). `build: { context: ., target: production }` is in very many real files. The engine can do it: `Method::Dockerfile { stage }` exists and works for apps, Compose passes `stage: None` (`prepare.rs:223`). files.md lists `build` as accepted without this limit.
- Do: `target` goes into `stage`, with the same check as for apps (`services/settings.rs`). `secrets`: map each name to its `environment`, `file` or `content` from the top of the file and add it to the build's secrets. `network`, `shm_size`, `ssh`, `extra_hosts`: leave out with a note or keep refusing. `dockerfile_inline`: write it as a file.
- Size: S for `target`, M with the others
- Files: crates/actions/src/areas/compose/file.rs, crates/engine/src/compose/prepare.rs, docs
- Test: a Dockerfile with two stages where the last one fails; `target` of the first goes live. A secret under another name than its variable arrives.
- Changes what runs for everybody: no, refused today
- Same files as: D13, D15, D16, D17, D19, D61, D64, D101, D113, D114

### D19. An optional `depends_on` and services in a profile
- Kind: bug of ours (seen in code) for `required: false`, missing feature for choosing profiles
- Links: [#540](https://github.com/Dokploy/dokploy/issues/540) (+4), [#2273](https://github.com/Dokploy/dokploy/issues/2273) (+0) = 4
- Podnest today: `Reader::after` (`file.rs:1014-1032`) ignores `required`. So `depends_on: { mailhog: { condition: service_started, required: false } }` with `mailhog` in a profile is refused by `check_order` (`file.rs:494-506`). Services with a profile are always left out (`file.rs:351-355`) and nobody can switch one on.
- Do: drop a dependency with `required: false` when that service is left out. Read `COMPOSE_PROFILES` from the project's env vars, as Docker Compose does: a service starts if one of its profiles is named there, or `*`.
- Size: S
- Files: crates/actions/src/areas/compose/file.rs, docs
- Test: unit tests for both, with and without the env var.
- Changes what runs for everybody: only if somebody has an env var `COMPOSE_PROFILES` already
- Same files as: D15, D16, D17, D18, D61, D114

### D20. Repositories that use SHA-256 cannot be deployed at all
- Kind: bug of ours (seen in code, and the Git part reproduced)
- Links: [#6472](https://github.com/Dokploy/dokploy/issues/6472) (+0)
- Podnest today: `get_commit` runs `git init -q --template=` (`crates/engine/src/build/source.rs:503`) and `empty` runs `git init -q --bare` (`:309`), which make SHA-1 repositories. Then a 64-character commit is fetched. Tried with git 2.43: `fatal: couldn't find remote ref <64 hex>`, exit 128, with protocol 1 and 2. With `--object-format=sha256` it works. Everywhere else Podnest allows 64 characters (`:330` and all hosts). Dokploy lost only previews, we lose every deploy, and `explain` (`:1028`) then wrongly says "The commit is not in the repository any more".
- Do: add `--object-format=sha256` to both `init` calls when the commit has 64 characters.
- Size: S
- Files: crates/engine/src/build/source.rs
- Test: in crates/engine/tests/build.rs or git.rs a repository made with `git init --object-format=sha256`: `fetch`, `history`, `differ` and `says_skip` work
- Changes what runs for everybody: no, 40-character commits stay as they are

### D21. Script in a config file cannot be started
- Kind: bug of ours (seen in code)
- Links: [#2892](https://github.com/Dokploy/dokploy/issues/2892) (+2)
- Podnest today: config files of an app always get mode 0644 (`crates/engine/src/deploy/files.rs:40`). Config files of a Compose project that begin with `#!` get 0755 (`crates/engine/src/compose/files.rs:187`). Trigger: config file `/start.sh` with start command `/start.sh`: permission denied.
- Do: use the Compose rule for apps too.
- Size: S
- Files: `crates/engine/src/deploy/files.rs`
- Test: real Docker, app with a `#!/bin/sh` config file as start command goes live.
- Changes what runs for everybody: yes, slightly: such files become executable at the next deploy

### D22. A Compose service with two ports gets one free address for both, so one page cannot be reached
- Kind: bug of ours (seen in code)
- Links: [#2555](https://github.com/Dokploy/dokploy/issues/2555) (+0), [#2071](https://github.com/Dokploy/dokploy/issues/2071) (+0). Sum 0
- Podnest today: the free address of every page after the first is `<project>--<service>` without the port (`crates/actions/src/areas/compose/stack.rs:52`), but the check allows the same service twice with different ports (`:483`). Input: pages `web:80`, `minio:9000`, `minio:9001`. Both MinIO pages become `shop--minio.apps…`, and the sites are kept by name, so the later one silently wins (`crates/engine/src/sites.rs:39`, `crates/engine/src/compose/sites.rs:125`). The API shows that address for the first one (`crates/api/src/routes/compose/mod.rs`, `position`). Services `my_api` and `my-api` clash the same way.
- Do: if the name is already taken by an earlier page, add the port: `shop--minio-9001`. Keep the first as it is, so no address that works changes.
- Size: S
- Files: crates/actions/src/areas/compose/stack.rs, crates/engine/src/compose/sites.rs, crates/api/src/routes/compose/mod.rs
- Test: three pages as above give three different addresses, and each leads to its own port
- Changes what runs for everybody: no. Only for projects with this clash, where the shared address goes to the first page instead of the last
- Same files as: D16, D23, D24, D61, D70, D82, D103, D113, D114

### D23. A Compose domain goes to the wrong service when two services have the same port, without any hint
- Kind: bug of ours (seen in code)
- Links: [#2071](https://github.com/Dokploy/dokploy/issues/2071) (+0), [#2628](https://github.com/Dokploy/dokploy/issues/2628) (+0), [#3672](https://github.com/Dokploy/dokploy/issues/3672) (+0). Sum 0
- Podnest today: the Domains tab only asks for "Port inside" (`dashboard/src/areas/domains/DomainForms.tsx:142`). The engine takes the first page with that port (`crates/engine/src/compose/sites.rs:44`). Input: pages `web:3000` and `api:3000`, domain `api.shop.com` with port 3000: visitors get `web`. The warning only compares ports (`:70`), so it says nothing. The way out is hidden: type the domain again in Settings under "Only for this domain" and deploy again.
- Do: for Compose projects, show a list "Page" (service and port) instead of the port, and save the service with the domain. Until then, warn when several pages have the chosen port and name the field in Settings.
- Size: S for the warning, M for the list
- Files: crates/engine/src/compose/sites.rs, crates/actions/src/areas/domains, dashboard/src/areas/domains/DomainForms.tsx
- Test: extend `a_domain_of_a_project_says_which_page_is_missing` with two services on port 80
- Changes what runs for everybody: no
- Same files as: D22, D61, D70, D103

### D24. "Only for this domain" of a Compose page is ignored if it has a capital letter or a typing error
- Kind: bug of ours (seen in code)
- Links: [#353](https://github.com/Dokploy/dokploy/issues/353) (+0), [#3013](https://github.com/Dokploy/dokploy/issues/3013) (+0). Sum 0
- Podnest today: a domain is saved in small letters by `read_host`, but the page's `host` is saved as typed (`stack.rs:479` only checks the characters, and `dashboard/src/areas/compose/form.ts:40` only trims). `choose` compares them exactly (`compose/sites.rs:44`). Input: `API.shop.com` in Settings, `api.shop.com` under Domains: the domain silently shows the first page. `bücher.de` is refused there, although the Domains tab takes it.
- Do: read the field with `read_name` on save and `readName` in the dashboard. Say so if no domain of the project has this name.
- Size: S
- Files: crates/actions/src/areas/compose/stack.rs, dashboard/src/areas/compose/form.ts
- Test: `API.shop.com` is saved as `api.shop.com` and leads to its page
- Changes what runs for everybody: no. Old rows can be compared without regard to case
- Same files as: D16, D22, D82, D113, D114

## 3. Bugs: domains

### D25. A server that was added by its private address tells people to put that private address into their DNS
- Kind: bug of ours (seen in code)
- Links: [#2615](https://github.com/Dokploy/dokploy/issues/2615) (+4), [#5548](https://github.com/Dokploy/dokploy/issues/5548) (+0), [#5894](https://github.com/Dokploy/dokploy/issues/5894) (+0). Sum 4
- Podnest today: a second server has one address only, the one for SSH (`crates/db/src/entities/servers.rs`, `host`). `Server::find` takes it as the public address (`crates/engine/src/domains/mod.rs:306`), and `record()` (`:595`) never asks `place::is_public`. Input: add a server as `10.0.0.5` (private network, VPN), put an app on it, add `shop.com`. The dashboard then shows "A shop.com 10.0.0.5", and with a connected DNS account "Create the record" would make exactly that record. Worse, `leads_here` (`:603`) then says "Here" because the DNS equals the saved address, so the domain becomes active and waits for a certificate that can never come.
- Do: an optional field "Public address" of a server, used for DNS. Without it and with a private `host`, show no record and say "Enter the public address of this server in its settings". A private record should only count as right for an install with `--tls internal`. First step without a new field: leave private addresses out of `record()`.
- Size: S for the first step, M with the field
- Files: crates/engine/src/domains/mod.rs, crates/actions/src/areas/servers, crates/api/src/routes/servers, dashboard/src/areas/servers/ServerSettings.tsx (a migration, or the existing `settings` table)
- Test: unit test that `record()` gives nothing for 10.0.0.5 and the public address when it is set
- Changes what runs for everybody: no, only servers with a private address
- Also asked as "The suggested DNS record can hold a private address": same links. leave out addresses that are not public when the record is made; the page already has a text for "no record known". Better: an optional "Public address" on the server.
- Same files as: D27, D28, D30, D65, D110

### D26. An app on a second server shows an address that never works
- Kind: bug of ours (seen in code)
- Links: [#5949](https://github.com/Dokploy/dokploy/issues/5949) (+1). Sum 1
- Podnest today: `crates/api/src/routes/services/mod.rs:256-259` gives every public app `https://<slug>.<apps domain>`, without looking at its server. The `*` record leads to the main server, whose Caddy only gets sites of its own server (`crates/engine/src/sites.rs:205`, `ServerId.eq(server_id)`), so it has no such name: a visitor gets a TLS error, or "There is no site here." with the wildcard certificate. The page still says "It always leads to this app, also without a domain of your own" (`dashboard/src/areas/domains/AppDomains.tsx:83`) and shows Visit. `PODNEST_URL` is wrong too (`crates/engine/src/deploy/facts.rs:97-117`), and the uptime check asks that address (`crates/engine/src/monitoring/sites.rs:221`), so it can report a healthy app as down.
- Trigger: add a second server, deploy an app there, open its address. Works only if somebody adds a DNS record for that one name by hand. The addresses of single deploys already have the right check (`crates/actions/src/areas/deploys/address.rs:69`, `server_id == LOCAL_SERVER`). `second_server.rs` misses it because it asks the second Caddy directly (`second.visit("shop.apps.test")`).
- Do: for the beta, give no free address for apps on other servers (API, `PODNEST_URL`, uptime check) and say "Add a domain that leads to <server>". Later, let the main Caddy pass these names on, as it does for copies (`spread/share.rs`).
- Size: S for the honest version, L for passing on
- Files: crates/api/src/routes/services, crates/engine/src/deploy/facts.rs, crates/engine/src/monitoring/sites.rs, dashboard/src/areas/domains
- Test: an app on another server has `url: null` and no uptime check until it has an own domain
- Changes what runs for everybody: no, only apps on other servers
- Same files as: D64

### D27. An old AAAA record is never pointed out, and blocks the certificate
- Kind: bug of ours (seen in code)
- Links: [#2474](https://github.com/Dokploy/dokploy/issues/2474) (+0, exactly this case: Hostinger's own AAAA), perhaps [#2009](https://github.com/Dokploy/dokploy/issues/2009) (+3) and [#190](https://github.com/Dokploy/dokploy/issues/190) (+0), whose cause is not known. Sum 0 to 3
- Podnest today: engine runs in Docker networks without IPv6 (`install/server/compose.yml`, networks `engine` and `database`), so it cannot ask any IPv6 address. That becomes `Leads::Unknown` (`crates/engine/src/domains/mod.rs:622`), and `judge` drops it without a word if an A record is right (`:746-748`). The helpful text "leads here, but also to ... Delete the AAAA record" can therefore not appear on a normal install. Let's Encrypt prefers IPv6, goes to the old host and fails. After 10 minutes the person reads "The DNS of shop.com is right, but Let's Encrypt gave no certificate. It must reach this server on the ports 80 and 443" (`:398`), which sends them the wrong way. Visitors with IPv6 also land on the old host.
- Trigger: A to this server, AAAA still on the registrar's parking page.
- Do: keep the Unknown addresses that are neither the server's own nor Cloudflare's. While there is no certificate, say "shop.com also has an AAAA record to X. If that is not this server, delete it", and do not say that the DNS is right. Do not block the domain.
- Size: S
- Files: crates/engine/src/domains/mod.rs
- Test: `judge` with (A, Here) and (foreign AAAA, Unknown) stays right, and the text for a missing certificate names the AAAA; with Cloudflare's AAAA it says nothing
- Changes what runs for everybody: no, only a message
- Not checked: some kernels may answer "cannot assign requested address" instead of "network unreachable". That would become `Elsewhere` (`:625`) and refuse good domains. Treat both the same.
- Same files as: D25, D28, D30, D65, D110

### D28. Cloudflare on "Flexible" gives an endless redirect, and Podnest says "Live"
- Kind: bug of ours (seen in code for the missing warning. The loop follows from Cloudflare's documented behaviour and was not tried)
- Links: [#349](https://github.com/Dokploy/dokploy/issues/349) (+0), [#91](https://github.com/Dokploy/dokploy/issues/91) (+0), [#4217](https://github.com/Dokploy/dokploy/issues/4217) (+0). Sum 0
- Podnest today: with "Flexible", Cloudflare asks port 80 for every HTTPS visitor, and port 80 answers everything with 308 to HTTPS (`crates/engine/src/routes/config.rs:102`), so the browser stops with ERR_TOO_MANY_REDIRECTS. The check asks for `/.well-known/podnest` through port 80, which answers before that redirect with the same word as port 443 (`config.rs:99`), so the domain counts as right. The site docs promise "without a redirect loop" (`site/src/content/docs/domains/own-domain.md:64`) and never name the setting.
- Do: for names that lead to Cloudflare, also ask over HTTPS, and let port 80 add a mark to its word. If HTTPS brings back the mark, show: "Cloudflare talks to this server without HTTPS. Set SSL/TLS to Full (strict) there." Add one line to the docs today.
- Size: S
- Files: crates/engine/src/routes/config.rs, crates/engine/src/domains/mod.rs, site/src/content/docs/domains/own-domain.md
- Test: like `a_proxy_that_always_uses_https_is_followed`, with a proxy whose HTTPS side goes to Caddy's port 80
- Changes what runs for everybody: a little: Caddy's config changes once, and proxied names get one more question per look
- Also asked as "Cloudflare's "Flexible" mode gives an endless redirect, while Podnest says Live": [#80](https://github.com/Dokploy/dokploy/issues/80) (+0). let port 80 answer the check with the word plus a mark. If all addresses are Cloudflare's, ask once more with HTTPS: if the mark comes back, say "Cloudflare talks to this server without HTTPS. Set SSL/TLS there to Full (strict)". Add it to own-domain.md and troubleshooting.md.
- Same files as: D25, D27, D30, D65, D80, D104, D110

### D29. Adding a domain can start a redirect circle that the other order refuses
- Kind: bug of ours (seen in code)
- Links: [#712](https://github.com/Dokploy/dokploy/issues/712) (+0), [#349](https://github.com/Dokploy/dokploy/issues/349) (+0), [#5875](https://github.com/Dokploy/dokploy/issues/5875) (+0). Sum 0
- Podnest today, two ways:
  1. Site rules refuse `/*` to `https://www.shop.com/*` if `www.shop.com` is already a domain of the app (`site_rules/mod.rs:405`, with a test). But `CreateDomain` never looks at the redirects. Input: first the rule, then add `www.shop.com` to the same app. The rule covers all its domains, so `www` leads to itself for ever.
  2. A domain that leads to another is only refused if that one is already active (`domains/mod.rs:391`). Input: `www.shop.com` leads to `shop.com` and still waits for DNS, then change `shop.com` to lead to `www.shop.com`. Both are accepted, and once DNS works they lead to each other.
- Do: in `Wanted::checked`, run the redirect check again with the new name among the hosts, and for domains of the same team look at waiting ones too.
- Size: S
- Files: crates/actions/src/areas/domains/mod.rs, crates/actions/src/areas/site_rules/redirects.rs
- Test: both inputs above are refused, and another team's waiting domain still does not count
- Changes what runs for everybody: no
- Also asked as "Two domains can lead to each other for ever": [#333](https://github.com/Dokploy/dokploy/issues/333) (+4), [#3088](https://github.com/Dokploy/dokploy/issues/3088) (+3), [#4043](https://github.com/Dokploy/dokploy/issues/4043) (+0), [#1963](https://github.com/Dokploy/dokploy/issues/1963) (+9). for domains of the same team, also refuse a target that waits and leads back to this name. Keep ignoring waiting domains of other teams.

### D30. A domain behind a CDN with more than 8 addresses never goes live
- Kind: bug of ours (seen in code for the limit. That Amazon CloudFront gives 4 IPv4 and 8 IPv6 addresses is from memory: check with `dig`)
- Links: [#1944](https://github.com/Dokploy/dokploy/issues/1944) (+0), [#5548](https://github.com/Dokploy/dokploy/issues/5548) (+0). Sum 0
- Podnest today: `judge` refuses every name with more than 8 addresses (`crates/engine/src/domains/mod.rs:75`, `:735`), before it looks whether they lead here, and tells the person to delete records. Input: `shop.com` at CloudFront with IPv6 on. A domain that was live before the CDN stays live, but gets a false alert "does not lead here as it should" after an hour.
- Do: raise the limit to 16. The 20 seconds per domain and the alias to one name already limit the work. Or accept if all 8 that were asked lead here and the rest is behind the same CNAME.
- Size: S
- Files: crates/engine/src/domains/mod.rs
- Test: change `a_name_with_many_slow_addresses_holds_up_nobody`, and add 12 addresses that all lead here
- Changes what runs for everybody: no
- Same files as: D25, D27, D28, D65, D110

### D31. For .co.uk, .com.br, .co.in and others, the DNS name to copy is wrong and www is not offered
- Kind: bug of ours (seen in code)
- Links: [#2133](https://github.com/Dokploy/dokploy/issues/2133) (+0), [#5875](https://github.com/Dokploy/dokploy/issues/5875) (+0). Sum 0
- Podnest today: `recordNames` cuts the last two parts (`dashboard/src/areas/domains/host.ts:50`), so for `shop.co.uk` the big copy button gives `shop` instead of `@`. Typed in at a provider, that makes `shop.shop.co.uk`. A comment calls it a guess, and the full name stands below. `otherWww` (`:41`) needs exactly two parts, so nobody with `shop.co.uk` is offered `www.shop.co.uk`.
- Do: know the common two-part endings (a short fixed list: co.uk, org.uk, com.au, com.br, co.in, co.za, co.nz, co.jp, com.tr, com.mx…). If the DNS account already knows the zone, use `dns_account.zone`.
- Size: S
- Files: dashboard/src/areas/domains/host.ts, DomainHelp.tsx
- Test: host.test.ts with `shop.co.uk` and `www.shop.co.uk` (its first line for `otherWww` keeps its result)
- Changes what runs for everybody: no
- Same files as: D110

### D32. Networks ignore a server whose network card takes smaller packets
- Kind: bug of ours (suspected)
- Links: [#3446](https://github.com/Dokploy/dokploy/issues/3446) (+7). Sum 7
- Podnest today: the networks of apps and builds are made with only a bridge name as option (`crates/engine/src/network.rs:79-81`), so Docker uses 1500 bytes. "mtu" is nowhere in the code, and the firewall script does not adjust TCP either. On clouds with 1450 or 1460 (OpenStack, Google Cloud, servers behind a VPN), large answers can hang: `npm install` or a TLS connection from a container stops without an error. [#3446](https://github.com/Dokploy/dokploy/issues/3446) itself is about Swarm between servers, so this is a related case and was not reproduced.
- Do: read the MTU of the interface with the default route, and set `com.docker.network.driver.mtu` on new networks if it is below 1500.
- Size: S to M
- Files: crates/engine/src/network.rs, crates/engine/src/host, perhaps install/server/podnest-firewall
- Test: `request()` with 1450 sets the option, with 1500 it does not. Try it on a real interface with MTU 1450
- Changes what runs for everybody: no, only new networks on such servers

## 4. Bugs: Git and previews

### D33. A pull request whose target branch is changed gets no preview
- Kind: bug of ours (seen in code)
- Links: [#6077](https://github.com/Dokploy/dokploy/issues/6077) (+0, names this exact gap), [#5580](https://github.com/Dokploy/dokploy/issues/5580) (+0)
- Podnest today: `crates/integrations/src/git/github.rs:328` accepts only `opened | reopened | synchronize | closed`, and `gitea.rs:201` the same with `synchronized`. Both hosts say `edited` when the target changes, also when GitHub itself does it after the lower pull request of a stack was merged. GitLab is right: it reads `changes.target_branch` (`gitlab.rs`, `read_merge_request`). Input: open PR `b -> a`, merge `a` and delete it, GitHub sends `edited` with `changes.base`, Podnest answers `None`. No preview until the next push.
- Do: take `edited` too, but only if `changes.base` (GitHub) or `changes.ref` (Gitea, Forgejo; check in their docs) is there. A new title alone must stay ignored.
- Size: S
- Files: crates/integrations/src/git/github.rs, gitea.rs
- Test: `edited` with a changed base gives `HookEvent::PullRequest` with the new `into`; `edited` with only a title gives `None`. Both hosts.
- Changes what runs for everybody: no, only apps with previews on
- Same files as: D37, D39, D125

### D34. The result of a preview cannot be a required check at GitHub
- Kind: bug of ours (seen in code)
- Links: [#3405](https://github.com/Dokploy/dokploy/issues/3405) (+7, "blocking the merge"), [#5760](https://github.com/Dokploy/dokploy/issues/5760) (+1)
- Podnest today: the name of the commit status is `podnest/<project>/<environment>/<service>` (`crates/engine/src/git/report.rs:139`). The environment of a preview is named `Shop PR 12` (`areas/previews/actions.rs:945`), so each pull request has another name. Branch protection needs one fixed name, so nobody can demand "the preview was deployed" before a merge.
- Do: for a preview of a pull request use a fixed name such as `podnest/<project>/preview/<service>`, or with the name of the app's own environment. Keep the start `podnest/`, because waiting for tests leaves those out.
- Size: S
- Files: crates/engine/src/git/report.rs, site/.../apps/previews.md (how to require it)
- Test: two pull requests of one app report the same `context`; two apps of one repository report different ones, also with the same name in two environments
- Changes what runs for everybody: no, only the name of the check of previews
- Also asked as ""Merge only if the preview works" cannot be set up at GitHub": [discussion 3091](https://github.com/Dokploy/dokploy/discussions/3091) (+1). For a service whose environment is a preview, use a fixed name such as `podnest/<project>/preview/<service>` (two apps of one project with the same name need the original environment in it too). Document it in previews.md.
- Same files as: D125

### D35. The config files of an app are missing in its previews
- Kind: bug of ours (seen in code)
- Links: [#5181](https://github.com/Dokploy/dokploy/issues/5181) (+0, file mounts missing in automatic deploys), related [#4311](https://github.com/Dokploy/dokploy/issues/4311) (+1, previews must not share volumes: we do that right)
- Podnest today: `create` and `follow` in `crates/actions/src/areas/previews/actions.rs:426` and `:781` copy settings, login gate, site rules, source, deploy key and env vars, but no row of `volumes`. Config files are such rows (`VolumeKind::File`, `areas/volumes/file.rs:93`). Copying an app does take them (`areas/copies/copy.rs:263`, `:399`). Input: app with a config file at `/app/config.yml`, open a PR: the preview starts without it and fails or runs with defaults. Neither docs page about previews says so.
- Do: copy only the `File` rows with their sealed text in `follow`, at each push. Never volumes or server folders, and nothing for a fork. A file can hold a login of the real database: if previews use a copy of the database, leave files out and say so on the tab.
- Size: M
- Files: crates/actions/src/areas/previews/actions.rs (reuse `file_content`/`save_file`), docs/previews.md, site/.../apps/previews.md
- Test: app with a config file, PR arrives, the copy has the same file; a fork's copy and one with hidden data have none; a changed file arrives with the next push
- Changes what runs for everybody: no, only previews
- Same files as: D12, D72, D137

### D36. Pull request number 11 gets no preview and nobody learns why
- Kind: bug of ours (seen in code)
- Links: [#4074](https://github.com/Dokploy/dokploy/issues/4074) (+0, the same limit in Dokploy; updates of open previews are right here)
- Podnest today: at 10 open previews `free_place` returns a conflict, and `received` only writes `tracing::warn!("no preview of pull request …")` (`crates/actions/src/areas/previews/mod.rs:112`). Nothing on the tab, the pull request or in the app. When a place is free again, nothing happens until a new push.
- Do: save the last refusal per app and show it on the **Previews** tab ("Pull request 31 got no preview: 10 are open").
- Size: S
- Files: crates/actions/src/areas/previews/{mod,state}.rs, crates/api/src/routes/previews, dashboard/src/areas/previews
- Test: eleven pull requests, the settings answer names the eleventh; closing one and pushing again clears it
- Changes what runs for everybody: no
- Same files as: D38, D72, D137

### D37. A repository that was renamed at GitHub stops deploying, and the message misleads
- Kind: bug of ours (seen in code for our side; that GitHub answers 301 is from knowledge of its API, not tried)
- Links: [#2635](https://github.com/Dokploy/dokploy/issues/2635) (+0)
- Podnest today: a push is matched by the saved name only (`crates/actions/src/areas/git/mod.rs:131`), and GitHub sends the new one, so it is dropped with `accepted: false`. **Deploy** asks `repos/<old>/installation`, and because redirects are off (`crates/integrations/src/http.rs:44`) the person reads "GitHub sent Podnest to another address. Enter the final address instead." (`:97`), although the app has no address, only a name.
- Do: when `token_for` meets a redirect, say "This repository was renamed or moved. Choose it again in the settings." Better later: save GitHub's repository ID and match by it.
- Size: S for the message, M with the ID
- Files: crates/integrations/src/git/github.rs, http.rs
- Test: stand-in answers 301 for `/repos/acme/old/installation`: the error names the repository and says what to do
- Changes what runs for everybody: no
- Same files as: D33, D39, D91, D109, D125

### D38. No preview for apps that a pull request does not touch
- Kind: small improvement
- Links: [#1989](https://github.com/Dokploy/dokploy/issues/1989) (+5, too many previews), same need as [#873](https://github.com/Dokploy/dokploy/issues/873) (+3, solved for pushes)
- Podnest today: `follow` copies the watched folders, but a first version always deploys: `let (Some(live), None) = … else { return Ok(Some(newest)) }` (`crates/engine/src/git/mod.rs:158`). Five apps of one repository with previews on: each pull request builds and runs five copies, also if it only changes `apps/web`.
- Do: if the app watches folders, compare the pull request's commit with the newest one of its target branch (`differ` exists) before making the copy. If that cannot be read, make it.
- Size: M
- Files: crates/actions/src/areas/previews/mod.rs (a job as for branches), crates/engine/src/previews
- Test: two apps with `apps/web` and `apps/api`, PR changes `apps/web`: one preview. A later push that changes `apps/api` brings the second
- Changes what runs for everybody: only apps with both previews and watched folders. Put it behind a tick, because a frontend may want its backend's preview too
- Also asked as "A pull request makes previews of apps it does not touch": [discussion 5547](https://github.com/Dokploy/dokploy/discussions/5547) (+1). In `engine`, before a preview is made, compare the pull request with the branch it goes into, with the same `differ`. If nothing watched changed, make none. An open preview is still updated. If the comparison fails, make it, as for pushes. Previews are made in `web` now, so the check needs a job.
- Same files as: D36, D137

### D39. GitHub Enterprise Cloud at ghe.com gets the wrong API address
- Kind: bug of ours (address seen in code; the failure is suspected, never tried with a real account)
- Links: [discussion 4427](https://github.com/Dokploy/dokploy/discussions/4427) (+1)
- Podnest today: With an address, the API is always `<address>/api/v3` (crates/integrations/src/git/github.rs:97), which is right for Enterprise Server only. For `https://acme.ghe.com` GitHub's own tool treats the host like github.com, and GitHub's docs name `api.SUBDOMAIN.ghe.com`. Input that triggers it: Address `https://acme.ghe.com`. Dokploy has this since 0.30.
- Do: If the host ends with `.ghe.com`, use `https://api.<host>` as the API and keep the web address. Say so in the field's help and in github.md.
- Size: S
- Files: crates/integrations/src/git/github.rs (`Place::new`), site/src/content/docs/git/github.md
- Test: `Place` of `https://acme.ghe.com` gives `https://api.acme.ghe.com`, and of `https://github.example.com` still `/api/v3`.
- Changes what runs for everybody: no
- Same files as: D33, D37, D125

## 5. Bugs: servers, updates and people

### D40. An update that fails while it copies the database leaves Podnest switched off
- Kind: bug of ours (seen in code)
- Links: [#4002](https://github.com/Dokploy/dokploy/issues/4002) (+0, 44 comments), [#3984](https://github.com/Dokploy/dokploy/issues/3984) (+0), [#3989](https://github.com/Dokploy/dokploy/issues/3989) (+0), [#4831](https://github.com/Dokploy/dokploy/issues/4831) (+0), [#3798](https://github.com/Dokploy/dokploy/issues/3798) (+0) = +0
- Podnest today: `update()` writes the note, stops `web` and `engine`, then calls `make_copy` (`install/server/podnest-admin:331-335`).
  Under `set -e`, an error there ends the script at once: no trap and nothing starts them again (all traps in the file are `trap ''`).
  Trigger: `pg_dump` fails (PostgreSQL restarting or damaged), `cp` has an I/O error, or the disk fills up meanwhile. If the dashboard asked,
  `requested_update` only writes `failed`, and nobody can read that because `web` is down. `podnest-recover.service` runs only at boot, and
  `podnest-room` stops early because of the note (`install/server/podnest-room`, "podnest-recover knows what to do"). `back`, `use-postgres`
  and the `put_copy_back` inside a failed update have the same hole. Hosted sites keep running.
- Do: an `EXIT` trap while the note exists that runs `recover` once. Or at least let `requested_update` run `recover` after a failure.
- Size: S to M
- Files: `install/server/podnest-admin`, `install/tests/on-server.sh`
- Test: in `on-server.sh` with PostgreSQL: make `pg_dump` fail (a `docker` wrapper in PATH), run `update`. It fails, the version is the old
  one, the health address answers, and no `updates/in-progress` is left.
- Changes what runs for everybody: no, only after a failed step. Needs care: it is the update script.

### D41. One failed automatic update switches automatic updates off for ever, also for the version with the fix
- Kind: bug of ours (seen in code). Partly on purpose: `a_version_that_did_not_start_ends_automatic_updates` in `crates/engine/tests/updates.rs`
- Links: [#4498](https://github.com/Dokploy/dokploy/issues/4498) (+0), [#3771](https://github.com/Dokploy/dokploy/issues/3771) (+0), [#3667](https://github.com/Dokploy/dokploy/issues/3667) (+0), [#3790](https://github.com/Dokploy/dokploy/issues/3790) (+1) = +1
- Podnest today: `is_due` returns `status.state != "failed" || status.tried.is_empty()` (`crates/engine/src/updates/mod.rs`, last line of
  `is_due`). It never compares `tried` with what is newest now, so 0.1.7 is not tried after 0.1.6 failed. And `tried` is filled as soon as the
  download worked (`fetch` writes `.found`), so failures that say nothing about the version count too: "Not enough free disk space"
  (`need_space`, called after `fetch`), "older than" (someone runs a preview newer than `latest`), and a power cut (`recover` tells `failed`).
  The page still says "On", and "One that did not start is not tried again" (`dashboard/src/areas/settings/Updates.tsx`). No message goes out.
- Do: hand the failed version to the server ("latest, but not 0.1.6"): it downloads, compares and stops quietly if it is the same. Fill `tried`
  only when the version really did not start. Tell the team once when an update failed.
- Size: M
- Files: `crates/engine/src/updates/mod.rs`, `install/server/podnest-admin` (`requested_update`, `update`), `Updates.tsx`
- Test: `updates.rs`: after `failed` with `tried` 0.2.0 it asks again the next day and names 0.2.0 as the one to skip. `on-server.sh`: with
  that request and the same image nothing stops; with a newer image it updates.
- Changes what runs for everybody: only installs with automatic updates on and a failed one.
- Same files as: D78

### D42. An app on several servers shows wrong usage, and huge traffic that never happened
- Kind: bug of ours (seen in code)
- Links: [#5863](https://github.com/Dokploy/dokploy/issues/5863) (+0), [#3182](https://github.com/Dokploy/dokploy/issues/3182) (+0), [#1735](https://github.com/Dokploy/dokploy/issues/1735) (+2), [#2155](https://github.com/Dokploy/dokploy/issues/2155) (+0) = +2
- Podnest today: the meter saves one row per server for the same service, with `server_id` empty
  (`crates/engine/src/monitoring/usage.rs`, `measure_all` calls `sums` inside the loop over servers; `sums` sets `server_id: Set(None)`).
  The chart then takes `AVG(cpu_milli)`, `AVG(memory_bytes)` and, for traffic, `LAG(net_in) OVER (ORDER BY at)` over all those rows
  (`crates/api/src/routes/services/usage_history.rs`, `sql`). So an app on 3 servers shows a third of its CPU and memory, and the network
  counters of different servers are subtracted from each other. Replayed with 2 servers at 10 GB and 1 GB: **81 GB "received" in 10 minutes**
  with nearly no traffic. Prometheus has the same fault: `newest.insert((service_id, server_id), sample)` keeps only one server's row
  (`crates/api/src/routes/metrics/mod.rs`, `add_all`), so its counter jumps between servers.
- Do: in `measure_all`, collect the sums of all servers first and save one row per service and minute. A server that did not answer needs care:
  its counter goes missing and comes back, which would look like traffic. So rather save the growth, or keep the last counter per server.
- Size: M
- Files: `crates/engine/src/monitoring/usage.rs`, `crates/api/src/routes/services/usage_history.rs`, `crates/api/src/routes/metrics/mod.rs`
- Test: `crates/engine/tests/monitoring_usage.rs`: one service on two fake servers, 400 MB and other counters on each; the history says
  800 MB and only the real traffic. Once more with one server missing for a minute. No test covers copies today.
- Changes what runs for everybody: no, only apps with copies on other servers.
- Same files as: D124

### D43. A server that is gone for good can never be removed if something moved away from it
- Kind: bug of ours (seen in code)
- Links: [#1761](https://github.com/Dokploy/dokploy/issues/1761) (+0), [#1075](https://github.com/Dokploy/dokploy/issues/1075) (+0), [#6578](https://github.com/Dokploy/dokploy/issues/6578) (+0) = +0
- Podnest today: by default a move keeps the app or a copy of its data on the old server for a day. The clean-up gives up while that server
  is offline: `end()` returns `Ok(())` if the status is `OFFLINE` (`crates/engine/src/server_moves/mod.rs`, start of `end`), so its entry
  stays. `DeleteServer` refuses while `left_on(...) > 0`: "What moved away is still here, for a day … Delete the server after that"
  (`crates/actions/src/areas/servers/mod.rs:330`). Trigger: move everything to a new server, switch the old one off at the host the same
  day, press "Remove server". It refuses for ever, and the text promises otherwise. There is also a lasting "does not answer" alert.
- Do: if the server is offline, let the person remove it with a warning ("what is still on it is given up"), and forget the entries.
- Size: S
- Files: `crates/actions/src/areas/servers/mod.rs`, `crates/actions/src/areas/moves/mod.rs`, perhaps `server_moves/mod.rs`
- Test: `crates/actions/src/areas/servers/tests.rs`: an offline server with one `Left` entry can be deleted with a warning and the entry is
  gone; an online one still refuses.
- Changes what runs for everybody: no.

### D44. "Runs here" leaves out copies of apps
- Kind: bug of ours (seen in code), small
- Links: [#1925](https://github.com/Dokploy/dokploy/issues/1925) (+0), [#6583](https://github.com/Dokploy/dokploy/issues/6583) (+1) = +1 (counted above)
- Podnest today: the list filters `server_id === server.id` (`ServerOverview.tsx`, `Apps`). Copies on other servers are rows in
  `service_servers`, and `Service` in the API has no field for them (`crates/api/src/routes/services/mod.rs:59`). So a server that runs only
  copies says "Nothing yet. Choose this server when you make an app", while "Remove server" refuses because of "1 service".
- Do: give `Service` the IDs of the servers with a copy, and list those with the word "Copy".
- Size: S
- Files: `crates/api/src/routes/services/mod.rs`, `openapi.json`, `ServerOverview.tsx`
- Test: API test: an app spread to a second server names that server. Screen test: it is in that server's list.
- Changes what runs for everybody: no.
- Same files as: D67, D124

### D45. Setting up another server may restart its other programs
- Kind: bug of ours (seen in code), small
- Links: none directly. Near: [#3376](https://github.com/Dokploy/dokploy/issues/3376) (+0), [#1972](https://github.com/Dokploy/dokploy/issues/1972) (+0)
- Podnest today: the installer sets `NEEDRESTART_SUSPEND=1` and says it "never restarts other programs of the server, such as SSH"
  (`install/install.sh`, `apt`). For another server the script sets `NEEDRESTART_MODE=a` (`crates/engine/src/servers/set_up.sh:25`), which
  means the opposite: on Ubuntu, `needrestart` then restarts every service that uses a library that was replaced.
- Do: use `NEEDRESTART_SUSPEND=1` there too.
- Size: S (one word)
- Files: `crates/engine/src/servers/set_up.sh`
- Test: a check that both scripts set the same variable, or a fake `needrestart` in the played server that must not run.
- Changes what runs for everybody: only when Docker is installed on a new server.
- Same files as: D73

### D46. A role for only one environment cannot open its project
- Kind: bug of ours (seen in code)
- Links: [#3394](https://github.com/Dokploy/dokploy/issues/3394) (+0), [#639](https://github.com/Dokploy/dokploy/issues/639) (+0), related [#1811](https://github.com/Dokploy/dokploy/issues/1811)
- Podnest today: `Grant::covers` (crates/actions/src/permission.rs:224-228) needs `limit == id`, so a grant for an environment never covers a target without one. The project routes ask with `environment_id: None` (crates/api/src/routes/projects/mod.rs:94, used at :112 and :133; crates/api/src/routes/map/mod.rs:115). Input: a member whose only role is "Member, project Shop, only Staging". `GET /projects` is empty, `GET /projects/{id}` and `/map` give 403, and the dashboard says there are no projects. Yet `/environments` and `/services` do return Staging. The dashboard offers this role (dashboard/src/areas/teams/Grant.tsx) and the site advertises it (site/src/data/features.ts:102).
- Do: show a project (name and icon) and its map to anyone with `projects.read` in at least one of its environments. The map already filters environments itself. Changing the project and its shared env vars stays closed.
- Size: M
- Files: crates/actions/src/permission.rs or crates/api/src/routes/projects, crates/api/src/routes/map, dashboard/src/api/access.ts
- Test: API test: a member limited to one environment lists the project, reads it and gets a map with only that environment; PATCH still gives 403. Note: `who_may_not_see_the_project_does_not_learn_its_name` in crates/api/tests/bin.rs now expects the opposite for the bin, so decide whether that stays.
- Changes what runs for everybody: no, only what such members can see

### D47. A member of one project gets no choice of server, and no private Git connection
- Kind: bug of ours (seen in code; for connections partly a choice, as they hold secrets)
- Links: [#4069](https://github.com/Dokploy/dokploy/issues/4069) (+0), [#1374](https://github.com/Dokploy/dokploy/issues/1374) (+1), [#789](https://github.com/Dokploy/dokploy/issues/789) (+0)
- Podnest today: `/servers` needs `servers.read` on the whole team, also in `may_use` (crates/api/src/routes/servers/mod.rs:115-121, 159-165), and `/connections` needs `connections.read` there (crates/api/src/routes/connections/mod.rs:145). For a role limited to a project both lists are empty. Then `ServerChoice.tsx:20` hides the field without a word, and the app goes to Podnest's own server (crates/actions/src/areas/services/mod.rs:110). `NewApp.tsx:101` shows no Git connection, so private repositories are out.
- Do: give names only (no address, no settings) of the team's servers to anyone with `services.create` in one of its projects. For connections, let an owner share one with a project, or at least say in the form why none is listed.
- Size: M
- Files: crates/api/src/routes/servers, crates/api/src/routes/connections, crates/actions/src/areas/services/source.rs, dashboard/src/areas/projects
- Test: API test: a project-only member lists two servers without host or username, and creates an app on the second
- Changes what runs for everybody: no. It widens what members see, so it needs a security look
- Same files as: D112

### D48. A status page cannot be changed through the API after one of its apps is deleted
- Kind: bug of ours (seen in code)
- Links: [#5425](https://github.com/Dokploy/dokploy/issues/5425) (+0, same kind of bug elsewhere in Dokploy)
- Podnest today: `checked_apps` runs `Found::find_active` on every app sent (crates/actions/src/areas/status_pages/mod.rs:141-148). Input: read a page with apps A and B, put B in the bin, send the list back with A renamed: "not found". The dashboard filters such apps out (dashboard/src/areas/status-pages/Apps.tsx:31-35), so this hits API, SDK and Terraform users.
- Do: keep an app that was already on the page even if it is in the bin, and only check new ones. If it is gone for good, drop it.
- Size: S
- Files: crates/actions/src/areas/status_pages
- Test: page with A and B, delete B, update with both: works; a new app in the bin is still refused
- Changes what runs for everybody: no

## 6. Bugs: dashboard, logs and messages

### D49. A pasted .env value that begins with # is saved empty, without a word
- Kind: bug of ours (seen in code, and confirmed by running a copy of the parser)
- Links: [#4694](https://github.com/Dokploy/dokploy/issues/4694) (+1), [#1462](https://github.com/Dokploy/dokploy/issues/1462) (+0), [#2132](https://github.com/Dokploy/dokploy/issues/2132) (+0), [#66](https://github.com/Dokploy/dokploy/issues/66) (+0), [#4137](https://github.com/Dokploy/dokploy/issues/4137) (+0), [#5180](https://github.com/Dokploy/dokploy/issues/5180) (+0) (same area, other inputs)
- Podnest today: `dashboard/src/areas/projects/env-file.ts:21` removes `(^|\s)#.*$`, also at the start of the value. `PASSWORD=#Secret1` and `COLOR=#ff0000` become empty. Values are secret by default, so nobody sees it. Also: `A="ab"cd` becomes `ab`; backtick quotes stay in the value, though our own Dokploy import removes them.
- Do: keep a # that directly follows `=`; remove only what comes after a space. Report text after a closing quote as a problem. Treat backticks as quotes.
- Size: S
- Files: `dashboard/src/areas/projects/env-file.ts`, `env-file.test.ts`
- Test: `A=#x` gives `#x`, `A=x #y` gives `x`, `A= # note` gives empty, `A="ab"cd` gives a problem, backtick value gives the inner text.
- Changes what runs for everybody: no, only new pastes

### D50. From an app in staging, the path at the top leads to production
- Kind: bug of ours (seen in code)
- Links: [#2792](https://github.com/Dokploy/dokploy/issues/2792) (+4), [#3224](https://github.com/Dokploy/dokploy/issues/3224) (+2), [#3165](https://github.com/Dokploy/dokploy/issues/3165) (+0)
- Podnest today: the project link has no environment (`dashboard/src/areas/projects/AppPage.tsx:101`), and the project page then takes the first one (`ProjectPage.tsx:39`, `?? all[0]`). Same in `compose/ComposePage.tsx:128`, `compose/NewCompose.tsx:43`, `templates/Installed.tsx:94`, and after deleting an app. Trigger: open an app in staging, click the project name: production is open, and the next "New app" or "Deploy all" goes there.
- Do: let steps of `Trail` carry a search, and pass the environment everywhere. Also go back to it after a delete.
- Size: S
- Files: `dashboard/src/ui/Trail.tsx` (shared, Integrator), the pages above
- Test: browser test: staging app, click the project, the staging tab is selected.
- Changes what runs for everybody: no

### D51. The address of a copied app ignores the name typed for it
- Kind: bug of ours (seen in code)
- Links: [#3671](https://github.com/Dokploy/dokploy/issues/3671) (+5), [#1061](https://github.com/Dokploy/dokploy/issues/1061) (+5), [#39](https://github.com/Dokploy/dokploy/issues/39) (+2), [#2426](https://github.com/Dokploy/dokploy/issues/2426) (+0)
- Podnest today: `crates/actions/src/areas/copies/copy.rs:227` makes the address from the old one: `free_slug(tx, &old.slug)`. Copy "shop" and name it "Billing": its address and its name for other apps are `shop-2`. No action changes it later. Tests in `copies/tests.rs:203-213` expect `shop-2` for copies that keep their name.
- Do: in `DuplicateService`, use the new name when it differs. Leave project and environment copies as they are. Later (M, missing feature): change an app's own address, with a warning that other apps use it.
- Size: S
- Files: `crates/actions/src/areas/copies/copy.rs`, `copies/mod.rs`, `copies/tests.rs`
- Test: copy "shop" as "Billing" gives `billing`; the existing tests stay green.
- Changes what runs for everybody: no, only new copies

### D52. An app that crashes again and again still says "Live"
- Kind: bug of ours (seen in code)
- Links: [#1557](https://github.com/Dokploy/dokploy/issues/1557) (+3), [#4339](https://github.com/Dokploy/dokploy/issues/4339) (+2), [#6455](https://github.com/Dokploy/dokploy/issues/6455) (+0). Sum 5
- Podnest today: `dashboard/src/areas/projects/words.ts:6-17` (`stateOfApp`) looks only at `stopped`, `live_deploy_id` and the newest deploy. The map (`map/facts.ts` `statusOf`) and the project card do the same. The engine knows better: `crates/engine/src/repair/crashes.rs:26` keeps an open alert `app.crashing`, and always runs. On app pages only the timeline and the alerts use it. Trigger: a version answers once, goes live, then exits at each start. The header is green "Live". Compose projects do show crashed parts (`compose/words.ts:9`).
- Do: give `Service` and `MapService` a field `crashing`, filled from the open alert in one query. Show "Crashing" in red in the header, on the map and on the card.
- Size: M
- Files: crates/api/src/routes/services, crates/api/src/routes/map, dashboard/src/areas/projects/words.ts, dashboard/src/areas/map/facts.ts, Projects.tsx, openapi.json
- Test: API test on both databases: an open `app.crashing` alert gives `crashing: true`, a closed one false. Unit test of `stateOfApp`.
- Changes what runs for everybody: no, only what is shown
- Same files as: D53, D79, D130

### D53. A stopped app counts as "Live" on the map and the project card
- Kind: bug of ours (seen in code)
- Links: [#6455](https://github.com/Dokploy/dokploy/issues/6455) (+0)
- Podnest today: Stopping an app keeps `live_deploy_id` and adds a row in `settings` (`crates/actions/src/areas/deploys/power.rs:31`). The card counts `one.live_deploy_id` only (`projects/Projects.tsx:91`), so a project whose apps are all stopped is green "Live". The map route says `live: row.live_deploy_id.is_some()` (`crates/api/src/routes/map/mod.rs:159`), and `facts.ts` `statusOf` turns that into "Live". The app's own page is right ("Stopped").
- Do: add `&& !one.stopped` on the card. Add `stopped` to `MapService` and show "Stopped".
- Size: S
- Files: dashboard/src/areas/projects/Projects.tsx, dashboard/src/areas/map/facts.ts, crates/api/src/routes/map/mod.rs, openapi.json
- Test: `facts.test.ts` with a stopped live app gives "Stopped". API test: stop an app, read the map.
- Changes what runs for everybody: no
- Same files as: D52, D79, D130

### D54. Typed changes are lost without a question
- Kind: bug of ours (seen in code)
- Links: [#4884](https://github.com/Dokploy/dokploy/issues/4884) (+1), [#2538](https://github.com/Dokploy/dokploy/issues/2538) (+0), [#6393](https://github.com/Dokploy/dokploy/issues/6393) (+0), [#4851](https://github.com/Dokploy/dokploy/issues/4851) (+0), [#558](https://github.com/Dokploy/dokploy/issues/558) (+0). Sum 1
- Podnest today: Escape in a window or side panel asks first (`ui/Window.tsx`, `useTyped`), but two ways do not: (1) the X of a side panel calls `close` directly (`ui/Window.tsx:147`). (2) Forms on a page have no guard: `useBlocker` is used only by the terminal (`terminal/Leave.tsx:15`), and `beforeunload` only there and in `DropFiles.tsx:92`. Trigger: open a pasted Compose file in Settings, edit it, click the tab Logs: the text is gone. Also, `key={saved}` (`compose/Settings.tsx:58`, `projects/AppSettings.tsx:45`) starts the form again when a teammate saves a setting, and drops what is typed.
- Do: a shared `Guard` with `useTyped` + `useBlocker` + `beforeunload`, showing the existing `KeepTyped`. Use it in Compose settings and app settings. Let the X ask as Escape does.
- Size: M (the X alone: S)
- Files: dashboard/src/ui/Window.tsx (shared), dashboard/src/areas/compose/Settings.tsx, dashboard/src/areas/projects/AppSettings.tsx
- Test: browser test: type in the Compose file, click another tab, "Close without saving?" appears, "Keep writing" keeps the text. The same with the X.
- Changes what runs for everybody: yes, a new question, only after typing
- Also asked as "What you typed in the settings is lost when you open another tab": same links. One small `AskBeforeLeaving` in `ui` with `useBlocker` and `beforeunload`, used in AppSettings, EnvVars, compose/Settings, SiteRules and the database settings. `changed` is known already.
- Also asked as "Leaving the settings of an app loses changes without a question": [#1878](https://github.com/Dokploy/dokploy/issues/1878) (+0), [#2064](https://github.com/Dokploy/dokploy/issues/2064) (+0). ask "Leave without saving?" when a field was changed.
- Same files as: D55, D148

### D55. Unsaved changes in the settings disappear when something else changes
- Kind: bug of ours (seen in code; how often it happens is suspected)
- Links: [#2016](https://github.com/Dokploy/dokploy/issues/2016) (+6), [#6478](https://github.com/Dokploy/dokploy/issues/6478) (+2) = 8
- Podnest today: `SettingsForm` of a Compose project has `key={saved}`, a text of name, source and settings (`dashboard/src/areas/compose/Settings.tsx:50-62`), and the page reads the service again every 5 seconds (`ComposePage.tsx:50,58`). If another person, an AI app or a second tab saves any setting, the form starts again and the Compose file somebody is typing is gone. The app settings do the same (`projects/AppSettings.tsx:45`). Unlike in Dokploy, a refresh without a change does nothing.
- Do: keep the form while it has unsaved changes, and show "Somebody changed these settings. Load the new ones" with a button.
- Size: S to M
- Files: dashboard/src/areas/compose/Settings.tsx, dashboard/src/areas/projects/AppSettings.tsx
- Test: browser test: type in the Compose file, rename the project through the API, wait 6 seconds, the text is still there.
- Changes what runs for everybody: no, only the page
- Same files as: D54, D148

### D56. Search can hide the exact name
- Kind: bug of ours (seen in code)
- Links: [#6107](https://github.com/Dokploy/dokploy/issues/6107) (+0)
- Podnest today: `ui/Jump.tsx:44-47` puts names that start with the text first, keeps their old order, and then cuts to 8. An exact name has no advantage. Trigger: `api-1` to `api-8` were made before `api`. Type `api`: `api` is not in the list, and Enter opens `api-1`.
- Do: rank exact, then start of the name, then start of a word, then the rest. Shorter names first within each.
- Size: S
- Files: dashboard/src/ui/Jump.tsx (shared)
- Test: unit test of a small `rank` function with the nine names above.
- Changes what runs for everybody: no
- Also asked as "Ctrl/⌘+K does not open search on a non-Latin keyboard": [#3495](https://github.com/Dokploy/dokploy/issues/3495) (+0). also accept `event.code === 'KeyK'` when `event.key` is not a Latin letter (so Dvorak stays right).

### D57. Emails have no Message-ID, and greet with a container's name
- Kind: bug of ours (missing header: seen in code. Refused or marked as spam because of it: suspected)
- Links: [#4842](https://github.com/Dokploy/dokploy/issues/4842) (+1, mail relay without a password). Found while tracing [#1834](https://github.com/Dokploy/dokploy/issues/1834) and [#2530](https://github.com/Dokploy/dokploy/issues/2530)
- Podnest today: `crates/integrations/src/notifications/email.rs:203` builds the message without `.message_id(None)`. lettre 0.11.27 (the locked version) adds only `Date` by itself (`message/mod.rs:435`), not a Message-ID. Mail servers can score or refuse mail without one. `email.rs:148` greets with `ClientId::default()`, the machine's hostname. `install/server/compose.yml` sets none, so that is a container ID such as `a1b2c3d4e5f6`. Servers that want a full domain in EHLO can refuse it, above all relays without sign-in. "Forgot password" and sign-in emails use the same code.
- Do: set a Message-ID `<random@domain of From>` and greet with the domain of `From` (or the dashboard's domain).
- Size: S
- Files: crates/integrations/src/notifications/email.rs
- Test: the stand-in mail server in the same file: the lines hold `Message-ID: <…@example.com>` and `EHLO example.com`.
- Changes what runs for everybody: yes, all SMTP emails. Try one real mail provider after it

### D58. The terminal has no key to copy, and dark text is hard to read
- Kind: bug of ours (seen in code)
- Links: [#907](https://github.com/Dokploy/dokploy/issues/907) (+1), [#6290](https://github.com/Dokploy/dokploy/issues/6290) (+0), [#5640](https://github.com/Dokploy/dokploy/issues/5640) (+0), [#4901](https://github.com/Dokploy/dokploy/issues/4901) (+0). Sum 1
- Podnest today: `terminal/Shell.tsx:57-97` makes xterm.js without any key handler. So on Linux and Windows Ctrl+C stops the program, and Ctrl+Shift+C opens the browser's developer tools. The theme sets only background and foreground (`Shell.tsx:61`), so black text from programs keeps xterm's default #2e3436 on #0c0c0e, which is almost invisible.
- Do: `attachCustomKeyEventHandler`: Ctrl+Shift+C, and Ctrl+C while something is selected, copy `getSelection()` and call `preventDefault`. Without HTTPS there is no clipboard API, so use `execCommand('copy')` there. Set `minimumContrastRatio: 4.5`.
- Size: S
- Files: dashboard/src/areas/terminal/Shell.tsx
- Test: browser test: select output, press Ctrl+Shift+C, read the clipboard. Ctrl+C without a selection still stops `sleep 100`.
- Changes what runs for everybody: yes, Ctrl+C with a selection copies instead of stopping

### D59. The live log's time filter promises more than it has
- Kind: bug of ours (seen in code)
- Links: [#2607](https://github.com/Dokploy/dokploy/issues/2607) (+1), [#5621](https://github.com/Dokploy/dokploy/issues/5621) (+0). Sum 1
- Podnest today: The server starts with the last 1,000 lines (`crates/api/src/routes/services/logs.rs:41`). "Last 24 hours", "Last hour" and the search only filter what the browser has (`logs/LiveLog.tsx:46,210`, `logs/lines.ts` `#fits`). On an app that writes 50 lines a second, "Last 24 hours" shows 20 seconds, and "No line fits." is said about a text that is in Docker's log. Nothing tells the person.
- Do: first step: say "Starts at 14:03, the last 1,000 lines" and point to "Older logs". Second step: an optional `since` or `lines` in the API, with a cap.
- Size: S for the words, M for loading more
- Files: dashboard/src/areas/logs/LiveLog.tsx, later crates/api/src/routes/services/logs.rs
- Test: unit test of the text with 1,000 first lines. API test for `since`.
- Changes what runs for everybody: no
- Same files as: D123

### D60. The docs say that crash alerts need a switch
- Kind: bug of ours (seen in code), only the docs
- Links: [#4339](https://github.com/Dokploy/dokploy/issues/4339) (+2, the same need)
- Podnest today: `site/src/content/docs/integrations/notifications.md`, row `app.*`, says that self-repair, disk space and security holes "need to be switched on". A reader learns that "keeps crashing" is off. `crates/engine/src/repair/crashes.rs:37` always runs, with no switch.
- Do: say "Crashes are always watched. The rest needs to be switched on."
- Size: S
- Files: site/src/content/docs/integrations/notifications.md
- Test: none needed, read it
- Changes what runs for everybody: no

## 7. Wanted features

### D61. Several copies of a service in a Compose project
- Kind: missing feature
- Links: [#2579](https://github.com/Dokploy/dokploy/issues/2579) (+57). The zero-downtime part ([#2497](https://github.com/Dokploy/dokploy/issues/2497) +5, [#617](https://github.com/Dokploy/dokploy/issues/617) +1, [#6224](https://github.com/Dokploy/dokploy/issues/6224)) is there already
- Podnest today: `deploy.replicas` above 1 gives the note "runs once, unless the project is on Docker Swarm" (`file.rs:1094-1103`), and `scale` is left out. Swarm is switched off. Apps have copies, also more while busy (`services/settings.rs`, `copies` and `most_copies`).
- Do: run `replicas` copies (up to 10) of a service that keeps no data and opens no port, and let Caddy share the visitors as for apps. Automatic copies later.
- Size: L
- Files: crates/engine/src/compose/{plan,run,sites,state,repair}.rs, crates/actions/src/areas/compose/file.rs (`totals` must count copies)
- Test: three copies answer in turn, one is killed and the page still answers, an update loses no request.
- Changes what runs for everybody: yes, for files that ask for replicas: they use more memory after the next deploy. After the beta.
- Same files as: D4, D13, D15, D16, D17, D18, D19, D22, D23, D70, D103, D114

### D62. A command after going live
- Kind: missing feature
- Links: [#110](https://github.com/Dokploy/dokploy/issues/110) (+43, asks for before and after; we have before)
- Podnest today: only `before_live_command`. The Coolify import lists `post_deployment_command` as not supported (`crates/api/src/routes/imports/coolify/describe.rs:399`). A webhook on "deploy live" exists (`notifications/send.rs:93`), but runs nothing in the app.
- Do: add "Command after going live", run once in the new version. If it fails, the app stays live and the deploy shows a warning. Take it over from Coolify.
- Size: M
- Files: `crates/actions/src/areas/services/settings.rs`, `crates/engine/src/deploy/`, `dashboard/src/areas/projects/AppFields.tsx`, the Coolify import
- Test: it runs once after the switch and not on a restart; exit code 1 leaves the version live with a warning.
- Changes what runs for everybody: no, empty by default
- Same files as: D6, D112, D143

### D63. Previews of apps that run a ready image
- Kind: missing feature
- Links: [#2386](https://github.com/Dokploy/dokploy/issues/2386) (+24), [#2874](https://github.com/Dokploy/dokploy/issues/2874) (+3), [#2014](https://github.com/Dokploy/dokploy/issues/2014) (+1) = 28
- Podnest today: `apps_of` matches `source.repo` with the Git repository (`areas/previews/mod.rs`), and for an image app that is the image name, so it never fits. The tab can only say "Its code has to come from a connected Git host". The reason behind [#2386](https://github.com/Dokploy/dokploy/issues/2386), builds that slow the server, is mostly solved: an app can build on GitHub's machines or on a build server.
- Do: after the API above exists, let it take `image tag` and a number: CI calls it after pushing `app:pr-12`. Closing by API, or after some days without a call.
- Size: L (M once previews can be made by API)
- Files: as above, plus crates/engine/src/deploy/source.rs
- Test: call with tag `pr-12`: preview with that image; second call updates it; only the app's own image name
- Changes what runs for everybody: no
- Same files as: D66, D106

### D64. Commit, address and branch as env vars in Compose projects
- Kind: missing feature
- Links: [#2715](https://github.com/Dokploy/dokploy/issues/2715) (+13), [#4006](https://github.com/Dokploy/dokploy/issues/4006) (+10), [#2466](https://github.com/Dokploy/dokploy/issues/2466) (+4) = 27
- Podnest today: apps get `PODNEST_URL`, `PODNEST_COMMIT` and `PODNEST_BRANCH` (`crates/engine/src/deploy/facts.rs:18-22`), also in the build. "Compose projects do not get them" (`site/.../apps/env-vars.md:40`): `facts::of` is only called in `engine/src/deploy/mod.rs`. Nobody gets the commit's message or the name of the environment, which two of the three issues ask for.
- Do: give `PODNEST_COMMIT` and `PODNEST_BRANCH` (and the URL of the first page) to `${NAME}` in Compose files and to their builds. Add `PODNEST_ENVIRONMENT` for both. For the message, `PODNEST_COMMIT_MESSAGE` only when running, or each commit breaks the build's cache.
- Size: M
- Files: crates/engine/src/compose/{version,prepare}.rs, crates/engine/src/deploy/facts.rs, docs
- Test: a file with `VERSION: ${PODNEST_COMMIT}` runs with the deployed commit; a person's own value wins
- Changes what runs for everybody: yes, a little: a file that names `${PODNEST_COMMIT}` now gets a value. If it were put into every container, each deploy would restart all of them, so only fill it in where the file names it
- Same files as: D13, D15, D16, D17, D18, D26, D101, D113, D114

### D65. A certificate over DNS for a normal domain
- Kind: missing feature
- Links: [#4312](https://github.com/Dokploy/dokploy/issues/4312) (+10, partly), [#447](https://github.com/Dokploy/dokploy/issues/447) (+7), [#3069](https://github.com/Dokploy/dokploy/issues/3069) (+7), [#3482](https://github.com/Dokploy/dokploy/issues/3482) (+1). Sum 25
- Podnest today: certificates over DNS exist for the apps domain and for a star. For `app.example.com`, `GetCertificate` is refused with "Podnest gets the certificate by itself" (`crates/actions/src/areas/domains/star.rs`, `account`). That needs port 80 or 443 open to the internet, so a server at home or in a VPN must use a star, a tunnel or an uploaded certificate. The dashboard's own name has no way over DNS.
- Do: allow the same choice for a normal domain; the code for stars in `engine/src/domains/star.rs` does nearly all of it. Then the dashboard's name.
- Size: M for domains, M more for the dashboard
- Files: crates/actions/src/areas/domains/star.rs, crates/engine/src/domains/{star.rs,mod.rs}, dashboard/src/areas/domains/StarCertificate.tsx
- Test: a name with a DNS account gets its certificate from the stand-in while ports 80 and 443 are closed
- Changes what runs for everybody: no, only if chosen
- Same files as: D25, D27, D28, D30, D110

### D66. Deploy hooks that say which image tag, commit and message
- Kind: missing feature
- Links: [#1942](https://github.com/Dokploy/dokploy/issues/1942) (+6), [#2484](https://github.com/Dokploy/dokploy/issues/2484) (+4), [#3398](https://github.com/Dokploy/dokploy/issues/3398) (+3), [#2782](https://github.com/Dokploy/dokploy/issues/2782) (+2), [#2712](https://github.com/Dokploy/dokploy/issues/2712) (+0), [#107](https://github.com/Dokploy/dokploy/issues/107), [#2446](https://github.com/Dokploy/dokploy/issues/2446), [#1754](https://github.com/Dokploy/dokploy/issues/1754) (+0) = 15
- Podnest today: the hook throws the body away and always deploys the newest (`crates/api/src/routes/hooks/deploy.rs:88-90`). A CI that builds `app:<sha>` must change the source through the API first. Every deploy from CI has no message. If Docker Hub calls it for three tags of one push, up to three deploys start (a newer one replaces one that still waits), also for tags the app does not use.
- Do: optional JSON `{ "tag", "commit", "message" }`. `tag` only replaces the tag of the same image, never its name. `commit` goes through the check that it is on the app's branch, which exists (`followed` in `engine/src/deploy/source.rs`). If the body is Docker Hub's own (`push_data.tag`), ignore tags that are not the app's.
- Size: M
- Files: crates/api/src/routes/hooks/deploy.rs, crates/actions/src/areas/deploys/mod.rs, crates/engine/src/deploy/source.rs, site/.../apps/auto- the same list
- Test: empty body as today; message shows in the list; another image name is refused; a commit of another branch fails; Docker Hub message for another tag answers `accepted: false`
- Changes what runs for everybody: no, an empty body stays as it is. Needs a security review: the hook's secret would choose code
- Also asked as "Deploy links: for Compose projects, and with a message and a version": [discussion 1966](https://github.com/Dokploy/dokploy/discussions/1966) (+2), [discussion 2802](https://github.com/Dokploy/dokploy/discussions/2802) (+2), [discussion 3045](https://github.com/Dokploy/dokploy/discussions/3045) (+2), [discussion 3381](https://github.com/Dokploy/dokploy/discussions/3381) (+4). Allow Compose projects. Take an optional small JSON: `message` (shown as plain text) for all. A `tag` for image apps would let the link choose what runs, so make it a tick of the link, off by default.
- Same files as: D63, D69, D106

### D67. See at a glance which app uses the memory and the processor
- Kind: missing feature
- Links: [#2487](https://github.com/Dokploy/dokploy/issues/2487) (+9), [#3884](https://github.com/Dokploy/dokploy/issues/3884) (+3), [#2800](https://github.com/Dokploy/dokploy/issues/2800) (+3), [#4653](https://github.com/Dokploy/dokploy/issues/4653) (+3), [#2316](https://github.com/Dokploy/dokploy/issues/2316) (+2), [#6491](https://github.com/Dokploy/dokploy/issues/6491) (+1), [#6583](https://github.com/Dokploy/dokploy/issues/6583) (+1), [#673](https://github.com/Dokploy/dokploy/issues/673) (+1) = +23
- Podnest today: a server's page has graphs of the server and a plain list "Runs here" with name and kind only
  (`dashboard/src/areas/servers/ServerOverview.tsx`, `Apps`). Usage of an app is only on its own Usage tab; the API reads one service at a
  time (`/services/{id}/usage`). When a server is at 95%, people must open each app. The numbers of every minute are already saved.
- Do: one read that gives the newest minute of all services a person may see, and show CPU and memory in "Runs here", the heaviest first.
  Say "Not measured" while monitoring is off.
- Size: M
- Files: `crates/api/src/routes/servers/mod.rs` or `services/usage.rs`, `dashboard/src/areas/servers/ServerOverview.tsx`, `openapi.json`
- Test: API test with three services of two teams: only the person's own, newest minute, right order. A screen test for the order.
- Changes what runs for everybody: no. One more read, only while the page is open. Do the find about wrong usage of an app on several servers first.
- Same files as: D44, D124

### D68. Preview only when a person asks: a label, a button or the API
- Kind: missing feature
- Links: [#1365](https://github.com/Dokploy/dokploy/issues/1365) (+17), [#1989](https://github.com/Dokploy/dokploy/issues/1989) (+5), [#5086](https://github.com/Dokploy/dokploy/issues/5086) (+1), [#1826](https://github.com/Dokploy/dokploy/issues/1826) (+0), [#3956](https://github.com/Dokploy/dokploy/issues/3956) (+0), [#2600](https://github.com/Dokploy/dokploy/issues/2600) (+0) = 23
- Podnest today: previews are on for every pull request or for none (`Wanted.pulls`, `areas/previews/state.rs`). Labels are never read: `github.rs:327` says "such as a new label, change nothing". The API has list, settings, approve, close and data, but no way to make one (`crates/api/src/routes/previews/mod.rs:177-184`). Pull requests that were open before the switch wait for their next push.
- Do: first "Only with this label", empty by default: read `labels` in pull request messages, take `labeled` and `unlabeled` too. Then `POST /services/{id}/previews` with a branch, which can use the existing `UpdatePreview::of_branch`. The label and branch must pass `Wanted`, or the 5-minute check closes the preview again (`engine/src/previews/mod.rs`, `look`).
- Size: M for labels, M for the API and button
- Files: crates/integrations/src/git/*.rs, crates/actions/src/areas/previews, crates/api/src/routes/{previews,hooks}, dashboard/src/areas/previews
- Test: PR without the label: nothing. Label added: one preview, also if three labels come at once. Label removed: closed
- Changes what runs for everybody: no, off by default

### D69. Variables that use other variables
- Kind: missing feature
- Links: [#3829](https://github.com/Dokploy/dokploy/issues/3829) (+12, partly there), [#4636](https://github.com/Dokploy/dokploy/issues/4636) (+4), [#5229](https://github.com/Dokploy/dokploy/issues/5229) (+3), [#5151](https://github.com/Dokploy/dokploy/issues/5151) (+2), [#6464](https://github.com/Dokploy/dokploy/issues/6464) (+0)
- Podnest today: values go to the app as typed; `${{NAME}}` is not read (`current_env` in `deploys/mod.rs`, `crates/engine/src/deploy/facts.rs`). A pasted `URL=postgres://${USER}@db` stays literal, with no warning. `PODNEST_URL`, commit and branch exist for apps (`facts.rs:20-46`), but not for Compose projects.
- Do: first (S) warn when a pasted value has `${…}`. Then read `${{NAME}}` from the same app and its shared variables, name what is missing and refuse circles. The result is secret if any part is. Pull requests from forks must get nothing new.
- Size: L (the warning alone: S)
- Files: `crates/actions/src/areas/deploys/mod.rs`, `crates/actions/src/areas/env_vars/`, `crates/engine/src/compose/`, `dashboard/src/areas/projects/EnvVars.tsx`
- Test: app variable with a project variable inside; circle refused; secret part hides the result; old `${X}` values unchanged.
- Changes what runs for everybody: no, only values with the new `${{ }}` form
- Same files as: D66, D93, D100

### D70. One domain for several apps, by path
- Kind: missing feature
- Links: [#825](https://github.com/Dokploy/dokploy/issues/825) (+11), [#4324](https://github.com/Dokploy/dokploy/issues/4324) (+3), [#1905](https://github.com/Dokploy/dokploy/issues/1905) (+2). Sum 16
- Podnest today: a domain has a Path, but no other app can have the rest. The same name is refused for a second app ("already belongs to", `crates/actions/src/areas/domains/mod.rs:418-426`) and for a second page of the same Compose project ("This app already has"). The database allows an active name once (`m0005_domain_claims.sql:21`), and the sites are kept by name (`crates/engine/src/sites.rs:37`). So shop.com for the page and shop.com/api for the API is not possible, and everything outside the path gives 404. Taking the path off is missing too, and the Dokploy import only notes it (`imports/dokploy/describe.rs:665`).
- Do: make host and path unique together within one team, sort longer paths first, and add "Take the path off before the app sees it".
- Size: L
- Files: crates/db migration, crates/actions/src/areas/domains, crates/engine/src/{sites.rs,routes,domains,compose/sites.rs}, dashboard/src/areas/domains, import
- Test: `/` and `/api` of one name reach two apps, `/apix` goes to the first, another team cannot take a path
- Changes what runs for everybody: yes, routing and a migration. After the beta
- Also asked as "One domain, several apps: shop.com for the site and shop.com/api for another app": [#648](https://github.com/Dokploy/dokploy/issues/648) (+0), [#676](https://github.com/Dokploy/dokploy/issues/676) (+0), [#1574](https://github.com/Dokploy/dokploy/issues/1574) (+0), [#2281](https://github.com/Dokploy/dokploy/issues/2281) (+0), [#3709](https://github.com/Dokploy/dokploy/issues/3709) (+0), [#4061](https://github.com/Dokploy/dokploy/issues/4061) (+0), [#5495](https://github.com/Dokploy/dokploy/issues/5495) (+0). allow the same name with different paths inside one team, longest path first, and a choice "The app does not see the path". Certificate and DNS check stay one per name.
- Same files as: D22, D23, D61, D103

### D71. Who owns the files of a volume
- Kind: missing feature
- Links: [#497](https://github.com/Dokploy/dokploy/issues/497) (+15). Sum 15
- Podnest today: the docs warn that "a new folder can belong to root" if the image does not run as root (`site/src/content/docs/apps/volumes.md:33`), but there is nothing to change it. A volume has only a name and a path (`crates/actions/src/areas/volumes/mod.rs`, `CreateVolume`). Rails and Node images with their own user then fail with "permission denied".
- Do: an optional "Owner (user:group)" on a volume, set once by a small helper container while the volume is empty. Or a button "Give the files to the app's user". Never for folders of the server.
- Size: M
- Files: crates/actions/src/areas/volumes, crates/engine/src/deploy or host, dashboard/src/areas/volumes
- Test: an image with USER 1000 writes into a new volume whose folder is not in the image
- Changes what runs for everybody: no

### D72. Env vars only for previews, and values that hold the preview's own address
- Kind: missing feature
- Links: [#2743](https://github.com/Dokploy/dokploy/issues/2743) (+6), [#1093](https://github.com/Dokploy/dokploy/issues/1093) (+5), [#2095](https://github.com/Dokploy/dokploy/issues/2095) (+1), [#5062](https://github.com/Dokploy/dokploy/issues/5062) (+1), [#4311](https://github.com/Dokploy/dokploy/issues/4311) (+1) = 14
- Podnest today: `copy_vars` (`areas/previews/actions.rs:827`) gives each preview the app's values. A person can change them only on one open preview, after it was already built once. So `APP_URL=https://shop.com` leads sign-ins of each preview to the real site. `PODNEST_URL` exists, but a framework that wants `NEXTAUTH_URL` cannot be given it: values of apps are never filled in (only Compose files know `${NAME}`, `engine/src/compose/version.rs`). Dokploy has separate env vars for previews, so people who move here lose them.
- Do: a list "Only in previews" on the Previews tab, laid over the copied values, never for forks. In it, `${PODNEST_URL}` and `${PODNEST_PULL_REQUEST}` are filled in. That also covers frontend and backend: `https://api-pr-${PODNEST_PULL_REQUEST}.apps.example.com`.
- Size: M
- Files: crates/actions/src/areas/previews/{actions,state}.rs, crates/actions/src/areas/env_vars, crates/api/src/routes/previews, dashboard/src/areas/previews
- Test: app has `APP_URL=https://shop.com`, previews have `APP_URL=${PODNEST_URL}`: the copy gets its own address on its first build, the app keeps its value, a fork gets none
- Changes what runs for everybody: no, empty by default
- Same files as: D12, D35, D36, D137

### D73. Ubuntu 26.04 and Debian 13 are refused
- Kind: missing feature
- Links: [#4501](https://github.com/Dokploy/dokploy/issues/4501) (+12), [#4349](https://github.com/Dokploy/dokploy/issues/4349) (+0), [#5471](https://github.com/Dokploy/dokploy/issues/5471) (+0) = +12
- Podnest today: the installer stops on everything but Ubuntu 22.04, 24.04 and Debian 12 (`install/install.sh`, `check_system`), also if
  Docker is there already. Another server is refused only if Docker is missing (`servers/set_up.sh`, `install_docker`). `docs/design.md:39`
  names these three, so it is a choice, but Ubuntu 26.04 is the current LTS and Debian 13 the current stable: many hosts offer them first.
  The installer names no fixed Docker version, so it does not have Dokploy's fault. Server safety already knows Debian 13.
- Do: add both to the two lists and the docs after the installer's tests pass on them.
- Size: S for the change, M with the tests
- Files: `install/install.sh`, `crates/engine/src/servers/set_up.sh`, `install/tests/clean-system.sh`, `site/src/content/docs/requirements.md`,
  `get-started/install.md`, `docs/design.md`
- Test: `install/tests/clean-system.sh ubuntu:26.04` and `debian:13`; then the real installer on one rented server of each.
- Changes what runs for everybody: no, only installs that are refused today. Not tried yet on either system.
- Same files as: D45

### D74. Volumes on a network disk (NFS, SMB)
- Kind: missing feature
- Links: [#790](https://github.com/Dokploy/dokploy/issues/790) (+11). Sum 11
- Podnest today: no trace of NFS or CIFS in the code, screens or docs. An owner can mount the share on the server and add it as a server folder.
- Do: first a short guide for that way. Later a volume kind "network disk", only for an owner of the install.
- Size: S for the guide, L for the feature
- Files: site/src/content/docs/apps/volumes.md, later crates/actions/src/areas/volumes
- Test: for the feature, an app reads a file from an NFS container
- Changes what runs for everybody: no

### D75. One password or login for a whole environment or project
- Kind: missing feature
- Links: [#1410](https://github.com/Dokploy/dokploy/issues/1410) (+9)
- Podnest today: the visitor password is set per app (crates/actions/src/areas/site_rules/mod.rs:85-100) and the login gate per service (`login_gate:<service>`, crates/actions/src/areas/gate/mod.rs:33,69). Ten staging apps means ten times, and a new one starts open.
- Do: a setting on the environment that its apps follow unless they have their own. Smaller first step: "Use this for other apps too".
- Size: M
- Files: crates/actions/src/areas/site_rules, crates/actions/src/areas/gate, the Caddy routes, dashboard/src/areas/site-rules, environment settings
- Test: set it on staging, create an app there: a visit without the password gives 401; production stays open
- Changes what runs for everybody: no, off by default

### D76. Open a database on your own computer without an app
- Kind: small improvement
- Links: [#1741](https://github.com/Dokploy/dokploy/issues/1741) (+6), [#2791](https://github.com/Dokploy/dokploy/issues/2791) (+1), [#5598](https://github.com/Dokploy/dokploy/issues/5598) (+2), [#5628](https://github.com/Dokploy/dokploy/issues/5628) (+0). Sum 9
- Podnest today: the private tunnel exists, but only inside `podnest dev`, in the folder of an app whose env vars name the database (crates/cli/src/dev.rs:46-76, :179; there is no other command in
  crates/cli/src/main.rs). To look into a database with TablePlus or DBeaver, people would open it to the internet.
- Do: `podnest db <name> [--port 5432]`: opens the same tunnel, prints host, port and user, and runs until Ctrl+C. Asks first for production, as `dev` does. Show the command on the Connect tab.
- Size: S
- Files: crates/cli/src/{main,tunnel,dev}.rs, dashboard/src/areas/databases/{Connect.tsx,words.ts}, site docs connect.md
- Test: start it against the test server, `SELECT 1` through the printed port; it ends with Ctrl+C
- Changes what runs for everybody: no

### D77. More in the file browser of an app
- Kind: small improvement
- Links: [#2239](https://github.com/Dokploy/dokploy/issues/2239) (+4), [#2920](https://github.com/Dokploy/dokploy/issues/2920) (+4), [#4333](https://github.com/Dokploy/dokploy/issues/4333) (+0), [#3266](https://github.com/Dokploy/dokploy/issues/3266) (+0)
- Podnest today: one file at a time, 5 MB at most (`crates/actions/src/areas/inspect/mod.rs:37`), no new folder, no rename (`dashboard/src/areas/inspect/Folder.tsx`).
- Do: upload several files, new folder, rename, and a higher limit by streaming instead of holding the file in memory.
- Size: M
- Files: `crates/actions/src/areas/inspect/`, `crates/engine/src/inspect/`, `dashboard/src/areas/inspect/`
- Test: real Docker: upload three files and one of 50 MB, rename one, read it back; memory stays flat.
- Changes what runs for everybody: no

### D78. Hear about a new version of Podnest
- Kind: missing feature
- Links: [#2663](https://github.com/Dokploy/dokploy/issues/2663) (+3), [#1648](https://github.com/Dokploy/dokploy/issues/1648) (+3). Sum 6
- Podnest today: Nothing says that a newer version exists. `settings/Updates.tsx` shows the installed version and "Update Podnest", and `crates/engine/src/updates/mod.rs` only asks the server for `latest`. Also, after one automatic update that did not start, automatic updates end until a person updates (on purpose: `updates/mod.rs` `is_due`, tested in `crates/engine/tests/updates.rs:149`), and no message says so.
- Do: once a day ask for the newest version, the way `podnest-admin` finds it. Show "0.1.6 is out" on the page, and send `server.update_ready` once per version to the first team. Send `server.update_failed` when an update failed. It must send nothing about the install, and have a switch.
- Size: M
- Files: crates/engine/src/updates, crates/api system route, dashboard/src/areas/settings/Updates.tsx, servers/alert.ts, docs
- Test: with a stand-in release server: a newer version gives one message, not two. The same version gives none.
- Changes what runs for everybody: yes, one request a day to the release server. The owner should decide the default
- Also asked as "Show that a newer Podnest is out, what it changes, and choose the version": [#4784](https://github.com/Dokploy/dokploy/issues/4784) (+1), [#3260](https://github.com/Dokploy/dokploy/issues/3260) (+1), [#282](https://github.com/Dokploy/dokploy/issues/282) (+0), [#3169](https://github.com/Dokploy/dokploy/issues/3169) (+0), [#5276](https://github.com/Dokploy/dokploy/issues/5276) (+0), [#3340](https://github.com/Dokploy/dokploy/issues/3340) (+0). first `UpdatePodnest { version: Option<String> }`. Then look up the newest versions at the registry only when a person opens the page (no check in the background, so no telemetry), with a link to the release notes.
- Same files as: D41

### D79. Put projects in an order
- Kind: missing feature
- Links: [#2398](https://github.com/Dokploy/dokploy/issues/2398) (+3), [#1614](https://github.com/Dokploy/dokploy/issues/1614) (+2). Sum 5
- Podnest today: The project page lists them as the API gives them, oldest first (`projects/Projects.tsx:71`, `crates/api/src/list.rs:57`). There is no sorting, no filter on the page and no pin. Cmd+K finds them by name.
- Do: a choice "Name, newest, last deployed" and a pin, both kept in the browser. No change to the server.
- Size: S
- Files: dashboard/src/areas/projects/Projects.tsx
- Test: unit test of the sorting. Browser test: the choice stays after a reload.
- Changes what runs for everybody: no, if "oldest first" stays the default
- Also asked as "Pin and archive projects": [#3704](https://github.com/Dokploy/dokploy/issues/3704) (+3), [#4025](https://github.com/Dokploy/dokploy/issues/4025) (+0), [#3906](https://github.com/Dokploy/dokploy/issues/3906) (+0). pin per person; archive hides the card under "Archived" and stops nothing.
- Same files as: D52, D53, D130

### D80. Behind another web server or CDN
- Kind: missing feature
- Links: [#130](https://github.com/Dokploy/dokploy/issues/130) (+3), [#804](https://github.com/Dokploy/dokploy/issues/804) (+2), [#3179](https://github.com/Dokploy/dokploy/issues/3179) (+1), [#5248](https://github.com/Dokploy/dokploy/issues/5248) (+0). Sum 6
- Podnest today: the installer stops if 80 or 443 is in use (`install/install.sh:83`), and the ports are fixed (`install/server/compose.yml:93`). Only Cloudflare is believed about a visitor's address (`routes/config.rs`, `believe`). Behind nginx, Bunny or a cloud's load balancer, all visitors have the proxy's address in IP rules, logs and apps.
- Do: an install setting "another web server is in front", with its address ranges and a port for Caddy, built like the tunnel mode. First step: only the trusted ranges.
- Size: M for the ranges, L for other ports
- Files: crates/core config, crates/engine/src/routes/config.rs, install
- Test: the address from a trusted range is used, the same header from elsewhere is not
- Changes what runs for everybody: no
- Also asked as "Podnest behind a proxy or load balancer of one's own": [#1286](https://github.com/Dokploy/dokploy/issues/1286) (+1), [#2528](https://github.com/Dokploy/dokploy/issues/2528) (+0), [#1567](https://github.com/Dokploy/dokploy/issues/1567) (+0), [#1481](https://github.com/Dokploy/dokploy/issues/1481) (+0). one setting "Proxies in front of this server" with a list of IP ranges. From those, and only those, take `X-Forwarded-For` and believe `X-Forwarded-Proto: https` on port 80. Later: other ports in the installer.
- Same files as: D28, D104

### D81. Start and stop all apps of an environment
- Kind: missing feature
- Links: [#1236](https://github.com/Dokploy/dokploy/issues/1236) (+4), [#4597](https://github.com/Dokploy/dokploy/issues/4597) (+3)
- Podnest today: there is "Deploy all" (`crates/actions/src/areas/deploys/all/mod.rs`, `ProjectPage.tsx`), but start and stop work on one app (`deploys/power.rs`).
- Do: add "Stop all" and "Start all" to the menu of an environment, with one undo that starts only what ran before.
- Size: M
- Files: `crates/actions/src/areas/deploys/`, API route, `dashboard/src/areas/projects/ProjectPage.tsx`
- Test: three apps, one already stopped: stop all, undo, and that one is still stopped.
- Changes what runs for everybody: no

### D82. A default memory and processor limit for new apps
- Kind: missing feature
- Links: [#2856](https://github.com/Dokploy/dokploy/issues/2856) (+7)
- Podnest today: new apps get 512 MB and no processor limit, fixed in the code (`crates/actions/src/areas/services/settings.rs:231`),
  Compose services 1024 MB (`compose/stack.rs:364`). Each must be changed by hand. Team limits exist, but they cap the sum.
- Do: two optional team settings that fill in what a new app does not name. What exists stays as it is.
- Size: M
- Files: `crates/actions/src/areas/services`, `compose/stack.rs`, `teams`, `dashboard/src/areas/teams/Limits.tsx`
- Test: with a default of 1024 MB a new app has 1024, one that names 256 has 256, and an older one is unchanged. On both databases.
- Changes what runs for everybody: no, empty by default.
- Same files as: D16, D22, D24, D113, D114

### D83. Choose the server that new apps get by default
- Kind: missing feature
- Links: [#3901](https://github.com/Dokploy/dokploy/issues/3901) (+6), [#1852](https://github.com/Dokploy/dokploy/issues/1852) (+0) = +6
- Podnest today: the choice always begins with Podnest's own server, because it is sorted first (`projects/server-choice.ts`, `choicesFor`;
  `ServerChoice.tsx`). With a small server for Podnest and a large one for apps, every new app starts on the wrong one. There is a way
  around it: take away "Runs apps" from Podnest's server (`ServerSettings.tsx`), but the list still offers that server and the API then
  refuses it (`check_place`), because `choicesFor` does not look at `roles`.
- Do: now: leave out servers that do not have the role `run`, which already gives people a default. Later: a default server for each team.
- Size: S
- Files: `dashboard/src/areas/projects/server-choice.ts` and its test
- Test: `server-choice.test.ts`: a local server with only `build` is not offered, and the other one is chosen.
- Changes what runs for everybody: no.

### D84. Send an invite by email
- Kind: missing feature
- Links: [#1834](https://github.com/Dokploy/dokploy/issues/1834) (+6), [#2530](https://github.com/Dokploy/dokploy/issues/2530) (+0). Sum 6
- Podnest today: `crates/api/src/routes/teams/invites.rs:129` makes a link, and the docs say "Send it to them yourself" (`site/src/content/docs/teams/members-and-roles.md:14`). Podnest can already write to people once an Owner chose an email connection (`crates/api/src/routes/auth/account/mail.rs`), but has no message for an invite.
- Do: if account emails are on, a tick "Send it by email" in the invite form. Use `mail::count` and `mail::later`. Keep the link as it is.
- Size: M
- Files: crates/api/src/routes/teams/invites.rs, auth/account/mail.rs, dashboard/src/areas/teams
- Test: API test with the mail stand-in: the invite arrives with its link. With emails off, the tick is missing and the link works.
- Changes what runs for everybody: no. Sign-in area, so it needs a review. May overlap with the topic "people"
- Also asked as "Invites: send them by email, and show expired ones": [#4541](https://github.com/Dokploy/dokploy/issues/4541) (+0), [#2986](https://github.com/Dokploy/dokploy/issues/2986) (+0), [#2733](https://github.com/Dokploy/dokploy/issues/2733) (+0). if account mail is on, offer to send the link. Keep expired invites in the list with "Make a new link".

### D85. Show a Compose project's volumes, and empty them
- Kind: missing feature
- Links: [#4619](https://github.com/Dokploy/dokploy/issues/4619) (+3), [#4194](https://github.com/Dokploy/dokploy/issues/4194) (+3), [#6192](https://github.com/Dokploy/dokploy/issues/6192) (+0), [#3428](https://github.com/Dokploy/dokploy/issues/3428) (+0) = 6
- Podnest today: `GET /services/{id}/volumes` gives them, but the dashboard has the Volumes tab only for apps (`volumes/app-tab.tsx`). A Compose page shows them nowhere, and starting again with empty volumes takes a new project.
- Do: a list on the project's page: name, which service uses it, path. Later "Start with empty volumes", which puts the old ones into the bin.
- Size: S for the list, M with emptying
- Files: dashboard/src/areas/compose/ComposePage.tsx, later crates/actions/src/areas/compose
- Test: browser test that a project with `data:/x` shows "data".
- Changes what runs for everybody: no

### D86. Pick an image from a connected registry
- Kind: missing feature
- Links: [#2204](https://github.com/Dokploy/dokploy/issues/2204) (+6)
- Podnest today: a person types the whole image name and then chooses the connection. `ImageRegistry` can only give an address and a login (`integrations/src/registries/mod.rs`).
- Do: list the tags of a typed image first (all registries can do that), names later, because Docker Hub and GitHub have no common way. Also a "Test" button for a connection: the docs say that a wrong login is only noticed at a deploy.
- Size: M
- Files: crates/integrations/src/registries, crates/api/src/routes/connections, dashboard/src/areas/projects/RegistryChoice.tsx
- Test: with a registry stand-in that needs a login.
- Changes what runs for everybody: no

### D87. Empty a database with one button
- Kind: missing feature
- Links: [#1120](https://github.com/Dokploy/dokploy/issues/1120) (+6)
- Podnest today: no action for it in crates/actions/src/areas/databases. People delete it and make a new one, which gets a new address while the old one is in the bin, so every app must be connected again.
- Do: a new empty volume, and the old one goes into the bin for 7 days. `exchange` in databases/upgrade.rs already does this for updates, with the way back.
- Size: M
- Files: crates/actions/src/areas/databases, crates/api/src/routes/databases, dashboard databases/Settings.tsx
- Test: row in, empty it, no tables, same address and password; go back, the row is there
- Changes what runs for everybody: no

### D88. Apps do not see the address of IPv6 visitors
- Kind: missing feature (partly a known gap)
- Links: [#2349](https://github.com/Dokploy/dokploy/issues/2349) (+5). Sum 5
- Podnest today: Caddy's networks have only IPv4, so Docker passes on IPv6 visitors with its gateway's address (said in `crates/engine/src/site_rules/mod.rs:29-32`). status.md names only the IP rules. But apps, request logs and visitor counts get the gateway too (`routes/config.rs:373-374`).
- Do: give Caddy's own network `podnest` IPv6 with a private range, so Docker keeps the sender. Say it in the docs until then.
- Size: M, with a real server
- Files: install/server/compose.yml, install/server/podnest-firewall, crates/engine/src/site_rules
- Test: on a server with IPv6, an app sees the visitor's own address
- Changes what runs for everybody: yes, the network of Caddy is made anew. After the beta

### D89. Stop a scheduled job that runs
- Kind: missing feature
- Links: [#2853](https://github.com/Dokploy/dokploy/issues/2853) (+5)
- Podnest today: Jobs can be created, changed, deleted and run (`crates/api/src/routes/crons/mod.rs:32-49`), not stopped. The only way is to delete the job, which also deletes its history, or to wait for the limit, up to a day. Switching it off does not stop the run. "Run a command" has a Stop (`crates/actions/src/areas/commands/mod.rs:182`), and the engine can already end a run (`crates/engine/src/crons/place.rs` `stop`).
- Do: an action `crons.stop` and `servers.crons.stop` like `StopCommand`, and a button on a run that is open. End with "It was stopped by a person." and no alert.
- Size: M
- Files: crates/actions/src/areas/crons, crates/engine/src/crons/run.rs, alert.rs, crates/api/src/routes/crons, dashboard/src/areas/crons/Crons.tsx, openapi.json
- Test: engine test: start `sleep 600`, stop it, its process is gone in 15 seconds, the run says why, no alert is open, and the next run starts.
- Changes what runs for everybody: no
- Same files as: D126

### D90. Open a port only on one address, such as the VPN's
- Kind: small improvement
- Links: [#2915](https://github.com/Dokploy/dokploy/issues/2915) (+1), [#5157](https://github.com/Dokploy/dokploy/issues/5157) (+1). Sum 2 ([#4715](https://github.com/Dokploy/dokploy/issues/4715) with +10, only on the server itself, already works)
- Podnest today: a port is for everyone or for 127.0.0.1 (`crates/engine/src/host/local.rs`, `host_ip`; `crates/actions/src/areas/ports/mod.rs:74`). In a Compose file, another address counts as `OpenTo::Other` (`compose/file.rs:214-220`).
- Do: a third choice with an address of the server, such as 100.x of Tailscale.
- Size: M
- Files: crates/actions/src/areas/ports, crates/core ContainerSpec, crates/engine/src/host, dashboard
- Test: the port answers at the chosen address and at no other. Also after a restart in which the VPN comes up later than Docker
- Changes what runs for everybody: no
- Also asked as "Open a port only on a private or VPN address": [#2276](https://github.com/Dokploy/dokploy/issues/2276) (+3). add a choice of the server's own addresses. If the address is gone, say so and do not open it to everyone.

### D91. Git through a web proxy
- Kind: missing feature
- Links: [#3068](https://github.com/Dokploy/dokploy/issues/3068) (+5), [#5824](https://github.com/Dokploy/dokploy/issues/5824) (+0)
- Podnest today: known and written down: "A server that reaches the internet only through a web proxy cannot fetch from Git" (`site/.../git/index.md:102`). Git always goes through Podnest's own gate (`engine/src/build/source.rs:835`), and proxy settings are left out on purpose (`:867`), because they would lead past the check for private networks.
- Do: after the beta: let the gate itself connect through a proxy that the owner set for the server. The gate must still check the target.
- Size: L
- Files: crates/engine/src/build/gate.rs, crates/integrations/src/{network,http}.rs
- Test: a stand-in proxy sees the clone; a private address stays refused
- Changes what runs for everybody: no. Needs a security review
- Same files as: D37, D109

### D92. An owner can help a member who forgot the password or lost the phone
- Kind: missing feature
- Links: [#4609](https://github.com/Dokploy/dokploy/issues/4609) (+4), [#3097](https://github.com/Dokploy/dokploy/issues/3097) (+0)
- Podnest today: without account mail, dashboard/src/areas/sign-in/ForgotPassword.tsx:32 sends people to `podnest-admin` on the server. An owner has no button for it, so it needs somebody with SSH.
- Do: an owner of the install makes a one-time reset link, reusing the mail link's ticket. Refuse it for other owners and company-run accounts, ask to sign in again, and record it in the history.
- Size: M
- Files: crates/api/src/routes/auth/account, crates/actions, dashboard/src/areas/teams
- Test: link works once, then is dead; a team admin and an API key get 403; old sessions end
- Changes what runs for everybody: no. It can take over accounts, so it needs a security review

### D93. Paste an updated .env over the old one
- Kind: small improvement
- Links: [#4636](https://github.com/Dokploy/dokploy/issues/4636) (+4, asks to share an existing variable), [#1334](https://github.com/Dokploy/dokploy/issues/1334) (+0), [#4126](https://github.com/Dokploy/dokploy/issues/4126) (+0)
- Podnest today: the paste saves one variable after another and stops at the first name that exists: "NAME is already set here." (`crates/actions/src/areas/env_vars/mod.rs:516-527`). Who gets a variable cannot be changed later.
- Do: show "3 new, 2 changed, 5 the same" and offer to replace; save all or nothing. Add "Share with the project" to the change window.
- Size: M
- Files: `crates/actions/src/areas/env_vars/mod.rs`, its API route, `dashboard/src/areas/projects/EnvVars.tsx`
- Test: paste with one existing and two new names: all three saved after the choice, none after cancel.
- Changes what runs for everybody: no
- Same files as: D69, D100

### D94. Let only some IP addresses reach an open database
- Kind: missing feature
- Links: [#2542](https://github.com/Dokploy/dokploy/issues/2542) (+3), [#2791](https://github.com/Dokploy/dokploy/issues/2791) (+1), [#2541](https://github.com/Dokploy/dokploy/issues/2541) (+4, names instead of ports). Sum 4 without the last
- Podnest today: open means the whole world ("Anyone on the internet can then try to sign in, also past the server's own firewall", crates/actions/src/areas/databases/public.rs, `preview`).
  There is no list of addresses. Apps have IP rules, databases do not.
- Do: an optional list of addresses next to the port, kept by the firewall part of `engine` in Docker's own chain for forwarded ports. Empty means as today.
- Size: L (every server, IPv6, after a restart of Docker)
- Files: crates/actions/src/areas/databases/public.rs, crates/engine/src/server_safety or databases, dashboard Access.tsx
- Test: two clients with other addresses, one gets in, the other does not, also after Docker restarts
- Changes what runs for everybody: no, only with a list. After the beta

### D95. MongoDB as a replica set of one server
- Kind: missing feature
- Links: [#370](https://github.com/Dokploy/dokploy/issues/370) (+3), [#654](https://github.com/Dokploy/dokploy/issues/654) (+1), [#6051](https://github.com/Dokploy/dokploy/issues/6051) (+0). Sum 4
- Podnest today: "It runs as one server without a replica set" (mongodb.rs:3, also in the docs), and the setting is kept back (`"replication*"` in `rules`). Prisma refuses to write without one, and
  transactions and change streams do not work.
- Do: a switch for new databases: `--replSet` with a key file made at the start, set up once after the first start, and `replicaSet`/`directConnection` in the address. The dump can then use `--oplog`-like consistency later.
- Size: M
- Files: crates/integrations/src/databases/mongodb.rs, crates/actions/src/areas/databases, NewDatabase.tsx
- Test: a transaction over two collections works, also after a restart, a restore and a change of password
- Changes what runs for everybody: no, off by default. After the beta

### D96. Let's Encrypt is the only source of certificates, although a second one is written already
- Kind: missing feature
- Links: [#996](https://github.com/Dokploy/dokploy/issues/996) (+4), [#3953](https://github.com/Dokploy/dokploy/issues/3953) (+0), [#4612](https://github.com/Dokploy/dokploy/issues/4612) (+0), [#3702](https://github.com/Dokploy/dokploy/issues/3702) (+0), [#1375](https://github.com/Dokploy/dokploy/issues/1375) (+0). Sum 4
- Podnest today: the config can add ZeroSSL as a second source (`crates/engine/src/routes/config.rs:120`), but only with an email address, and the one caller always passes none (`crates/engine/src/engine.rs:176`). So at a limit or an outage of Let's Encrypt a new domain gets nothing. A company's own ACME server or Google's cannot be chosen.
- Do: an optional setting "Email for certificates" that switches the second source on, and says that the address goes to ZeroSSL. The CAA hint must then name both.
- Size: S to M
- Files: crates/core/src/config.rs, crates/engine/src/engine.rs, install/server/compose.yml, docs
- Test: with an email the config has two sources, without it none
- Changes what runs for everybody: no, off without an email

### D97. Take Podnest off a server when it is removed
- Kind: missing feature
- Links: [#6563](https://github.com/Dokploy/dokploy/issues/6563) (+1), [#3508](https://github.com/Dokploy/dokploy/issues/3508) (+3) = +4
- Podnest today: "Podnest forgets it. Nothing on it is touched" (`ServerSettings.tsx`, `Forget`). So `podnest-caddy` keeps ports 80 and 443,
  and the firewall service and timer stay. The docs do not say how to take them away (`operate/uninstall.md` is only about the main server).
  Another Podnest that gets this server then keeps using the old Caddy, with its old certificates and settings (`set_up.sh` only makes a
  missing one), and nginx or another platform cannot use the ports.
- Do: for the beta, list the commands in the docs. Later a box "Also remove Podnest's parts from it", off by default, before it is forgotten.
- Size: S (docs), M (the box)
- Files: `site/src/content/docs/servers/add-a- the same list`, then `crates/engine/src/servers`
- Test: `second_server.rs`: after it no `podnest-*` container, network or unit is left, and Docker and volumes stay.
- Changes what runs for everybody: no.

### D98. MCP by address, for ChatGPT and claude.ai
- Kind: missing feature
- Links: [#5708](https://github.com/Dokploy/dokploy/issues/5708) (+3), [#4952](https://github.com/Dokploy/dokploy/issues/4952) (+0)
- Podnest today: MCP runs only as a local program over stdio (crates/mcp/src/lib.rs:36-37). Hosted AI apps need an HTTPS address with OAuth; no such route was found in crates/api or crates/server.
- Do: an `/mcp` address with OAuth that makes a normal AI key, so plans and approvals stay the same. Off by default. Better after the beta.
- Size: L
- Files: crates/mcp, crates/api, dashboard key settings
- Test: a client signs in by OAuth, lists tools, and a change waits for approval; switched off, the address gives 404
- Changes what runs for everybody: no, if off by default

### D99. Keys for programs that belong to no person
- Kind: missing feature
- Links: [discussion 3352](https://github.com/Dokploy/dokploy/discussions/3352) (+2), [discussion 5796](https://github.com/Dokploy/dokploy/discussions/5796) (+1)
- Podnest today: "A key belongs to a person" (crates/actions/src/areas/keys/mod.rs:3). When that person leaves the team, `delete_keys_of_strangers` deletes their keys (crates/actions/src/areas/teams/members.rs:145), so the team's scripts and Terraform stop.
- Do: After the beta: a team key with a role and a place, made by whoever may give that role. Until then, show the keys that end with it when a member is removed.
- Size: L (the warning alone: S)
- Files: crates/actions/src/areas/keys and teams, crates/api guard, dashboard api-keys
- Test: a team key still works after its maker left, and can never do more than its role.
- Changes what runs for everybody: no

### D100. Tell people which env vars a project expects
- Kind: small improvement
- Links: [#2326](https://github.com/Dokploy/dokploy/issues/2326) (+3). Sum 3
- Podnest today: `.env.example` is only written in exports (`crates/actions/src/areas/compose_export/mod.rs`), never read from a repository.
- Do: at a build from Git, save the names (never the values) from `.env.example`, and show "3 names in .env.example are not set" with a button to add them.
- Size: M
- Files: crates/engine/src/repo_settings, dashboard/src/areas/projects/EnvVars.tsx
- Test: a repository with A and B, and A set, shows only B
- Changes what runs for everybody: no
- Same files as: D69, D93

### D101. Files and patches for a Compose project from Git
- Kind: missing feature
- Links: [#4113](https://github.com/Dokploy/dokploy/issues/4113) (+2), [#2434](https://github.com/Dokploy/dokploy/issues/2434) (+0), [#5292](https://github.com/Dokploy/dokploy/issues/5292) (+0) = 2
- Podnest today: a project from Git may have no files of its own ("The file comes from Git, so leave this empty", `compose/mod.rs` `check_origin`), and `patch` exists only for apps (`deploy/mod.rs:400`). A settings file that must not be in the repository can only be written as `configs: content:` in the file.
- Do: let `files` also work with Git, laid over the repository's files. That covers most uses of a patch.
- Size: M
- Files: crates/actions/src/areas/compose/mod.rs, crates/engine/src/compose/prepare.rs, dashboard/src/areas/compose
- Test: a Git project mounts `./secret.conf`, which exists only in Podnest, and goes live; a change of it alone restarts only its service.
- Changes what runs for everybody: no
- Same files as: D13, D15, D16, D18, D64, D113, D114

### D102. A scheduled job in its own copy of the app
- Kind: missing feature
- Links: [#4781](https://github.com/Dokploy/dokploy/issues/4781) (+2), [#6095](https://github.com/Dokploy/dokploy/issues/6095) (+0). Sum 2
- Podnest today: A job always runs inside the live container (`crates/engine/src/crons/place.rs` `find`). If there is none it fails, "is not running, so the command cannot run" (`place.rs:79`), and a deploy in the middle cuts the job off (`crons/run.rs` `first_time`). A fresh copy exists for commands that run once (`crates/engine/src/commands`), for apps only.
- Do: a choice "Run in a fresh copy" for app jobs, which uses the same code as `commands`.
- Size: L
- Files: crates/engine/src/crons, crates/engine/src/commands, crates/actions/src/areas/crons, a migration, dashboard/src/areas/crons/CronForm.tsx
- Test: engine test: a job of 20 seconds in a copy ends with code 0 although the app is deployed meanwhile.
- Changes what runs for everybody: no, off by default. After the beta

### D103. Switch a domain off without deleting it
- Kind: small improvement
- Links: [#4696](https://github.com/Dokploy/dokploy/issues/4696) (+1). Sum 1
- Podnest today: a domain can only be removed. Undo brings it back with its settings, but with several teams it needs its proof again. Dokploy has the switch, and our import leaves such domains out with a note (`imports/dokploy/describe.rs`, `enabled`).
- Do: a switch that keeps the row and takes the site out of Caddy.
- Size: M
- Files: crates/actions/src/areas/domains, crates/engine/src/sites.rs, crates/engine/src/compose/sites.rs, dashboard
- Test: switched off gives 404, switched on works again without a new proof
- Changes what runs for everybody: no
- Also asked as "Switch one domain off without deleting it": [#4237](https://github.com/Dokploy/dokploy/issues/4237) (+0), [#5390](https://github.com/Dokploy/dokploy/issues/5390) (+0), [#5554](https://github.com/Dokploy/dokploy/issues/5554) (+0). a switch "Visitors reach the app here". Off: a page with 503, the name and certificate stay.
- Same files as: D22, D23, D61, D70

### D104. The app inside speaks only HTTPS
- Kind: missing feature
- Links: [#2873](https://github.com/Dokploy/dokploy/issues/2873) (+0, 10 comments). Sum 0
- Podnest today: Caddy always speaks plain HTTP with an app (`crates/engine/src/routes/config.rs:362-380` sets no `transport`). Programs such as Portainer on 9443 or UniFi answer with an error page or a 502.
- Do: a switch "This port speaks HTTPS" on a domain or app, as a `transport` with TLS that does not check the certificate inside the server.
- Size: M
- Files: crates/actions/src/areas/domains, crates/engine/src/routes/{config.rs,mod.rs}, dashboard/src/areas/domains
- Test: an app with its own self-made certificate answers through its domain
- Changes what runs for everybody: no
- Also asked as "Apps that only speak HTTPS inside answer "502"": [discussion 3128](https://github.com/Dokploy/dokploy/discussions/3128) (+1). A tick "The app itself speaks HTTPS" for an app and each Compose page. Caddy's transport gets `tls` with `insecure_skip_verify`, because the way is inside the server's own network. The health check needs the same.
- Same files as: D28, D80

### D105. Backups of files are not compressed
- Kind: missing feature
- Links: [discussion 2991](https://github.com/Dokploy/dokploy/discussions/2991) (+1), and Dokploy has gzip there since [#5206](https://github.com/Dokploy/dokploy/issues/5206)
- Podnest today: The files of volumes are a plain `tar` (crates/engine/src/backups/project.rs:43), which is then encrypted (seal.rs). Encrypted data cannot be made smaller by any store afterwards, so a volume of texts, SQL or logs costs its full size each time. libSQL's copy and Podnest's own copy (own.rs) are not compressed either. PostgreSQL, MySQL and MongoDB are.
- Do: gzip at a fast level between `tar` and the encryption. `flate2` is there already. `podnest_volumes: 2` in the first line says that it is packed, and 1 is still read. Measure first: an app is offline while its files are copied, so a slow processor must not make that longer.
- Size: M
- Files: crates/engine/src/backups (project.rs, download and check). Somebody is on the speed of large backups now, so give it to them.
- Test: a volume of 50 MB text gives a much smaller backup and comes back the same; a backup made before the change still comes back.
- Changes what runs for everybody: yes, every new backup of files
- Same files as: D135

### D106. Two logins for the same registry in one Compose project
- Kind: missing feature (refused on purpose, with a clear message)
- Links: [discussion 4111](https://github.com/Dokploy/dokploy/discussions/4111) (+1, 5 comments)
- Podnest today: `login_among` refuses with "Two connections are for registry.gitlab.com. Leave only one of them" (crates/engine/src/deploy/source.rs:88-93). GitLab gives out deploy tokens for one repository each, so a project with two private images from there cannot run. Single apps are fine.
- Do: An optional field "Only for images that start with" in registry connections, such as `registry.gitlab.com/acme/shop`. The longest fit is used. Two that fit equally are still refused.
- Size: M
- Files: crates/integrations/src/registries, crates/engine/src/deploy/source.rs, docs private-images.md
- Test: two connections of one registry with different beginnings each download their own image; the login never goes to an image outside its beginning.
- Changes what runs for everybody: no
- Same files as: D63, D66

### D107. Plain HTTP for old devices
- Kind: missing feature
- Links: [discussion 1721](https://github.com/Dokploy/dokploy/discussions/1721) (+1)
- Podnest today: Every name on port 80 is led to HTTPS (crates/engine/src/routes/config.rs, `to_https` in the server `plain`). Devices that cannot do HTTPS cannot reach an app.
- Do: After the beta, if at all: a tick for each domain, with a warning. Never for the dashboard, the login gate or a site with a password.
- Size: M
- Files: crates/engine/src/routes, crates/actions/src/areas/domains
- Test: with the tick, `http://` answers from the app; all others still lead to HTTPS.
- Changes what runs for everybody: no

### D108. Stop a backup that runs
- Kind: missing feature
- Links: [#2962](https://github.com/Dokploy/dokploy/issues/2962) (+1)
- Podnest today: the API can list, read, make, restore and delete backups, not stop one (crates/api/src/routes/backups/mod.rs); Delete shows only for done and failed ones (Copies.tsx, `mayDelete`). A backup can run for 12 hours, and
  one of an app keeps it offline for up to an hour. The worker itself knows `stop` (make.rs, `stop.cancelled()`), and `tidy` ends the row.
- Do: a Stop button that cancels the job. For apps, wake them at once and remove what was sent.
- Size: M
- Files: crates/actions/src/areas/backups/make.rs, crates/engine/src/backups/make.rs, api routes, Copies.tsx
- Test: stop a slow backup of an app: it answers again within seconds, no file is left, the row says it was stopped
- Changes what runs for everybody: no
- Same files as: D7, D129, D135, D136

### D109. Backup places with an own certificate
- Kind: missing feature
- Links: [#2846](https://github.com/Dokploy/dokploy/issues/2846) (+0, 7 comments), [#1552](https://github.com/Dokploy/dokploy/issues/1552) (+0)
- Podnest today: the HTTP client takes only public certificates (crates/integrations/src/http.rs:38), and S3 and WebDAV have no field for another one. MinIO or Nextcloud at home with an own certificate cannot be used.
- Do: an optional field "Certificate (PEM)" for S3 and WebDAV. Never a switch that turns the check off.
- Size: S
- Files: crates/integrations/src/http.rs, backup_stores/{s3,webdav}.rs
- Test: a test server with its own certificate: refused without the field, works with it
- Changes what runs for everybody: no
- Same files as: D37, D91

### D110. Use a domain although the DNS check says no
- Kind: missing feature
- Links: [#5548](https://github.com/Dokploy/dokploy/issues/5548) (+0), [#3981](https://github.com/Dokploy/dokploy/issues/3981) (+0), [#2044](https://github.com/Dokploy/dokploy/issues/2044) (+0), [#4881](https://github.com/Dokploy/dokploy/issues/4881) (+0). Sum 0
- Podnest today: a domain only goes live if the public DNS leads here. Podnest asks the domain's own public name servers and believes their "no such name" (`crates/engine/src/domains/dns.rs`, `look`). A name that exists only in a home or company DNS (Pi-hole, split DNS) therefore waits for ever, and names without a dot, such as Tailscale's short names, are refused (`names.rs`, `read_host`). There is no button to go on.
- Do: a button "Use it anyway" on a waiting domain, for an Owner of the install, with a clear warning. It still needs the team's proof if there are several teams. Certificate: an own one, or through the DNS account.
- Size: M
- Files: crates/actions/src/areas/domains, crates/engine/src/domains/mod.rs, dashboard/src/areas/domains/DomainHelp.tsx
- Test: a forced name answers without DNS, a Member cannot force it, and another team's name cannot be taken
- Changes what runs for everybody: no. Needs a safety review
- Same files as: D25, D27, D28, D30, D31, D65

### D111. Show the webhook address, and create the webhook
- Kind: missing feature
- Links: [#6573](https://github.com/Dokploy/dokploy/issues/6573) (+0), [#4662](https://github.com/Dokploy/dokploy/issues/4662) (+0), [#4412](https://github.com/Dokploy/dokploy/issues/4412) (+0). Few votes, but it blocks every host except GitHub
- Podnest today: "The dashboard does not show the webhook address yet" stands in five docs pages (`site/src/content/docs/git/{gitlab,gitea,bitbucket,azure-devops,any-address}.md`). People must open `/api/v1/connections` and read an ID from JSON. In the dashboard, no file under `areas/connections` or `areas/projects` names `/hooks/git/`.
- Do: on each Git connection except GitHub show `https://<dashboard>/api/v1/hooks/git/<id>` with a copy button and the events to choose. Later a button "Create the webhook" for GitLab and Gitea, which have an API for it.
- Size: S for showing it, M for creating it
- Files: dashboard/src/areas/connections, the five docs pages
- Test: dashboard test: a GitLab connection shows the address with its ID, a GitHub one does not
- Changes what runs for everybody: no

### D112. A way to switch off deploys on a push
- Kind: missing feature
- Links: [#2574](https://github.com/Dokploy/dokploy/issues/2574) (+0), [#3466](https://github.com/Dokploy/dokploy/issues/3466) (+0)
- Podnest today: "Deploy when someone pushes" has only two choices, a commit or a tag (`dashboard/src/areas/projects/AppFields.tsx:380`), and `SourceSpec` has no field for "never" (`areas/services/source.rs`). With a GitHub connection each push to the branch deploys. The only ways around it are a tag pattern that never fits, or going back to an old version. `auto_deploy_paused_at` exists, but only going back or an import sets it, and it still builds each push.
- Do: a third choice "Only when I press Deploy". `received` and the 6-hour look skip such services. Deploy hooks still work, and previews keep working.
- Size: M
- Files: crates/actions/src/areas/{services/source,git/mod}.rs, crates/engine/src/git/mod.rs, crates/db migration or a row in `settings`, dashboard AppFields.tsx and compose
- Test: push to such an app: no job; **Deploy** takes the newest commit; the look for missed pushes leaves it alone
- Changes what runs for everybody: no, the default stays
- Same files as: D6, D47, D62, D143

### D113. Choose a build server for one Compose project
- Kind: missing feature
- Links: [#5900](https://github.com/Dokploy/dokploy/issues/5900) (+0), [#5224](https://github.com/Dokploy/dokploy/issues/5224) (+0). The same wish for apps had [#711](https://github.com/Dokploy/dokploy/issues/711) (+45) and is built
- Podnest today: `prepare.rs:158` always passes `elsewhere: false`, so a Compose project uses a build server only if Podnest's own server is set to build nothing at all.
- Do: a setting `build_on` with server or build server, as for apps.
- Size: S to M
- Files: crates/actions/src/areas/compose/{stack,mod}.rs, crates/engine/src/compose/prepare.rs, dashboard/src/areas/compose/StackFields.tsx
- Test: as in the app's build server test, with a project of two built services.
- Changes what runs for everybody: no
- Same files as: D13, D15, D16, D18, D22, D24, D64, D82, D101, D114

### D114. More than one Compose file
- Kind: missing feature
- Links: [#1727](https://github.com/Dokploy/dokploy/issues/1727) (+0), [#5799](https://github.com/Dokploy/dokploy/issues/5799) (+0) = 0, but official guides such as symfony-docker need it
- Podnest today: one path only (`StackSettings.path`), and `include` and `extends` are refused as unknown keys (`file.rs:332-337`, `748`).
- Do: a list of paths, merged by Docker Compose's rules before `Project::read` checks the result. The checks for safety then see the whole.
- Size: L, because the rules for lists are many
- Files: crates/actions/src/areas/compose/{file,stack}.rs, crates/engine/src/compose/prepare.rs, dashboard
- Test: pairs of files compared with what `docker compose config` gives.
- Changes what runs for everybody: no. After the beta.
- Same files as: D13, D15, D16, D17, D18, D19, D22, D24, D61, D64, D82, D101, D113

### D115. All scheduled jobs on one page
- Kind: missing feature
- Links: [#5032](https://github.com/Dokploy/dokploy/issues/5032) (+0)
- Podnest today: Jobs are listed only for one service or one server (`/services/{id}/crons`, `/servers/{id}/crons` in `crates/api/src/routes/crons/mod.rs`). A list of all does not exist. Alerts for failed jobs do.
- Do: `GET /crons` with what the caller may see, its last run and next time, and a page for it.
- Size: M
- Files: crates/api/src/routes/crons, dashboard/src/areas/crons, openapi.json
- Test: API test on both databases: someone with one project sees only its jobs, and no server jobs.
- Changes what runs for everybody: no

### D116. Move everything from one server to another
- Kind: missing feature
- Links: [#6578](https://github.com/Dokploy/dokploy/issues/6578) (+0), [#1075](https://github.com/Dokploy/dokploy/issues/1075) (+0). Moving one service, which works here, was the most wanted thing of this topic: [#812](https://github.com/Dokploy/dokploy/issues/812) (+71), [#2260](https://github.com/Dokploy/dokploy/issues/2260) (+34),
  [#3689](https://github.com/Dokploy/dokploy/issues/3689) (+25), [#1339](https://github.com/Dokploy/dokploy/issues/1339) (+14), [#1230](https://github.com/Dokploy/dokploy/issues/1230) (+8), [#4329](https://github.com/Dokploy/dokploy/issues/4329) (+7)
- Podnest today: a move is for one service, in its own settings (`dashboard/src/areas/servers/MoveServer.tsx`, `POST /services/{id}/move`).
  Retiring a server with 20 services means 20 times the same four steps, and it is easy to forget one.
- Do: "Move services" on the server's page: tick services or a whole project, choose the target once, see the warnings together, and queue the
  moves that exist. They already run one after the other.
- Size: M
- Files: `dashboard/src/areas/servers`, perhaps a list in `crates/api/src/routes/moves`
- Test: three services, one that cannot move: two moves are queued, the third shows its reason.
- Changes what runs for everybody: no. After the beta: moves with data were never tried on real servers.

### D117. Copy an app to another server
- Kind: small improvement
- Links: [#4010](https://github.com/Dokploy/dokploy/issues/4010) (+0), [#429](https://github.com/Dokploy/dokploy/issues/429) (+0), [#4885](https://github.com/Dokploy/dokploy/issues/4885) (+0)
- Podnest today: a copy always stays on the same server (`crates/actions/src/areas/copies/copy.rs:242`). You have to copy and then move.
- Do: add a server choice to the copy window.
- Size: M
- Files: `crates/actions/src/areas/copies/`, its API route and window
- Test: the copy has the chosen server, and a server of another team is refused.
- Changes what runs for everybody: no

### D118. One API key for several teams
- Kind: missing feature (low value)
- Links: [#6271](https://github.com/Dokploy/dokploy/issues/6271) (+0)
- Podnest today: a key has one `team_id` (crates/db/src/entities/api_keys.rs:10).
- Do: put it in docs/later.md. One key per team is safer.
- Size: L
- Files: docs/later.md
- Test: none
- Changes what runs for everybody: no

### D119. OCI Vault as a place for secrets
- Kind: missing feature (low value)
- Links: [#5713](https://github.com/Dokploy/dokploy/issues/5713) (+0)
- Podnest today: nine other stores work (AWS, Azure, Doppler, Infisical, 1Password, Phase, Scaleway, Vault), not Oracle's.
- Do: put it in docs/later.md, or add one more store.
- Size: M
- Files: crates/integrations (secret stores), dashboard connection form
- Test: the same fake-server test the other stores have
- Changes what runs for everybody: no

## 8. Small improvements

### D120. A Dockerfile with `ARG NEXT_PUBLIC_…` gets an empty value, without a word
- Kind: small improvement of a deliberate choice; for a person it looks like a bug (seen in code)
- Links: [#407](https://github.com/Dokploy/dokploy/issues/407) (+8), [#1244](https://github.com/Dokploy/dokploy/issues/1244) (+3), [#241](https://github.com/Dokploy/dokploy/issues/241) (+0), [#1245](https://github.com/Dokploy/dokploy/issues/1245) (+0), [#2207](https://github.com/Dokploy/dokploy/issues/2207) (+0) = 11
- Podnest today: env vars reach a Dockerfile only as build secrets (design.md:262-266, "which the docs must explain"). `deploy/mod.rs:463-468` passes only the pull request number and Podnest's own facts as arguments. So `ARG NEXT_PUBLIC_API_URL` builds a website with an empty address and the deploy is green. The box "The build sees it too" is on. No page of the docs shows `RUN --mount=type=secret,id=NAME,env=NAME`. The Dokploy import only notes it.
- Do: pass env vars with `build_time` and without `secret` also as arguments (leave out names with `BUILDKIT_`, which `build_args` refuses). For a secret one whose name stands in an `ARG` line, write one log line that says what to do. Explain both in env-vars.md and builds.md.
- Size: S
- Files: crates/engine/src/deploy/mod.rs, crates/engine/src/build/dockerfile.rs, maybe github_builds, docs
- Test: `dockerfile.rs`: `ARG A`, `ARG B`; A is not secret and arrives, B is secret, stays empty, and the log names B but not its value.
- Changes what runs for everybody: little: a Dockerfile that has such an `ARG` now gets a value. Only values that are not marked secret, because arguments stay in the image's history.
- Same files as: D6, D16, D143

### D121. The name of the GitHub app is the same for each connection
- Kind: small improvement
- Links: [#98](https://github.com/Dokploy/dokploy/issues/98) (+10), [#2265](https://github.com/Dokploy/dokploy/issues/2265) (+1), [#858](https://github.com/Dokploy/dokploy/issues/858) (+0) = 11
- Podnest today: the name is always `Podnest <domain>` (`crates/api/src/routes/git/github.rs:108`). Names are unique in all of GitHub, and the app is `"public": false`, so each organization needs its own. The second organization, or connecting again after a removal, always meets "Name is already taken", and the person has to think of another one.
- Do: put the organization and a few random letters into it, within the 34 characters: `Podnest acme k3f9`.
- Size: S
- Files: crates/api/src/routes/git/github.rs, crates/api/tests/git.rs
- Test: two starts give two names, each at most 34 characters, also with a long domain
- Changes what runs for everybody: no, only new connections
- Same files as: D125

### D122. Permission boxes miss connections, notifications and more
- Kind: small improvement
- Links: [#587](https://github.com/Dokploy/dokploy/issues/587) (+4), [#5487](https://github.com/Dokploy/dokploy/issues/5487) (+0), [#1934](https://github.com/Dokploy/dokploy/issues/1934) (+0); related, an "almost owner" role: [#707](https://github.com/Dokploy/dokploy/issues/707) (+45), [#3417](https://github.com/Dokploy/dokploy/issues/3417) (+2), [#3404](https://github.com/Dokploy/dokploy/issues/3404) (+0)
- Podnest today: `things` (dashboard/src/areas/teams/permissions.ts:11-34) has no box for connections, notifications, alerts, usage, tags or assistant. They must be typed by hand, so you need to know the name. [#707](https://github.com/Dokploy/dokploy/issues/707) itself is covered: a team can have several owners.
- Do: add the boxes, and a test that compares the list with the server's permissions.
- Size: S
- Files: dashboard/src/areas/teams/permissions.ts
- Test: every permission the server asks for has a box or is on a short list of exceptions
- Changes what runs for everybody: no

### D123. Normal lines look like errors when a program writes to stderr
- Kind: small improvement
- Links: [#1996](https://github.com/Dokploy/dokploy/issues/1996) (+3), [#2922](https://github.com/Dokploy/dokploy/issues/2922) (+1), [#4589](https://github.com/Dokploy/dokploy/issues/4589) (+0), [#4538](https://github.com/Dokploy/dokploy/issues/4538) (+0), [#3305](https://github.com/Dokploy/dokploy/issues/3305) (+0). Sum 4
- Podnest today: Better than Dokploy, no guessing by words. But each line of the error stream gets a red ground and a red "err" (`logs/LogRows.tsx:21,101,123`), for apps and databases. PostgreSQL's image, nginx's error log and Python's `logging` write normal messages there, so a healthy database is red all over. Builds are already left out for this reason (`marksErrors`, `LiveLog.tsx:246`).
- Do: no red ground for the stream. Keep a grey "err", and leave it out for databases. Color only a level that the line states itself (JSON `level`, `ERROR`/`FATAL` at the start).
- Size: S
- Files: dashboard/src/areas/logs/LogRows.tsx, LiveLog.tsx, old-logs/OldLogs.tsx
- Test: unit test of `levelOf(line)`: "LOG: checkpoint complete" and "failed=0" are not errors, `{"level":"error"}` is.
- Changes what runs for everybody: yes, the look of logs
- Same files as: D59

### D124. Show swap on a server
- Kind: small improvement
- Links: [#2375](https://github.com/Dokploy/dokploy/issues/2375) (+3), [#4652](https://github.com/Dokploy/dokploy/issues/4652) (+1) = +4
- Podnest today: the installer adds 2 GB of swap on small servers (`install/install.sh`, `add_swap`), but only `MemTotal` and `MemAvailable`
  are read (`crates/engine/src/host/usage.rs`, `of_server`). A server that lives from its swap looks fine and is slow.
- Do: read `SwapTotal` and `SwapFree` from the same text and show "Swap: 1.2 of 2 GB" under memory. No new column needed if it is only live.
- Size: S live, M with history (new columns)
- Files: `crates/engine/src/host/usage.rs`, `monitoring/usage.rs`, `usage_samples`, `ServerOverview.tsx`
- Test: `of_server` with swap lines, and without them (no swap is 0, not an error).
- Changes what runs for everybody: no extra work, the file is already read.
- Same files as: D42, D44, D67

### D125. GitHub's own "View deployment" button
- Kind: small improvement
- Links: [#5856](https://github.com/Dokploy/dokploy/issues/5856) (+1), [#5760](https://github.com/Dokploy/dokploy/issues/5760) (+1) = 2
- Podnest today: a commit status with a link to the dashboard (`engine/src/git/report.rs`) and one comment. The Deployments panel stays empty.
- Do: also report through GitHub's Deployments API with the preview's address, inactive when closed. Needs the right `deployments: write`, so existing apps at GitHub have to accept it. Must fail silently without it.
- Size: M
- Files: crates/integrations/src/git/github.rs, crates/engine/src/git/report.rs, crates/api/src/routes/git/github.rs
- Test: stand-in gets in progress, success with the address, inactive; a 403 changes nothing else
- Changes what runs for everybody: no
- Same files as: D33, D34, D37, D39, D121

### D126. The message "was deployed" does not say where
- Kind: small improvement
- Links: [discussion 3897](https://github.com/Dokploy/dokploy/discussions/3897) (+2)
- Podnest today: A webhook can hear `deploy.live`, also for previews, but it holds only the project, environment, number, branch and the page in the dashboard (crates/engine/src/deploy/alert.rs, `say`). No address of the app, commit or number of the pull request. So tests that should run against a fresh preview must guess its address.
- Do: Add the facts "Address" (if the app is public) and "Commit", and "Pull request" for previews.
- Size: S
- Files: crates/engine/src/deploy/alert.rs, docs notifications.md
- Test: the webhook of a live preview holds `https://shop-pr-7.<apps domain>` and the commit; a private app holds no address.
- Changes what runs for everybody: yes, messages get two more lines
- Also asked as "The commit in messages about deploys": [#5806](https://github.com/Dokploy/dokploy/issues/5806) (+0)
- Same files as: D89

### D127. Choose vector search or maps instead of typing an image
- Kind: small improvement
- Links: [#694](https://github.com/Dokploy/dokploy/issues/694) (+2), [#218](https://github.com/Dokploy/dokploy/issues/218) (+0), [#6289](https://github.com/Dokploy/dokploy/issues/6289) (+0), [#3741](https://github.com/Dokploy/dokploy/issues/3741) (+0). Sum 2
- Podnest today: the field "Own image" under "More choices" (LimitFields.tsx). People must know the image and keep it in step with the version, which is how the first bug above happens.
- Do: for PostgreSQL a select "With: nothing / pgvector / PostGIS / TimescaleDB" that fills in the image for the chosen version.
- Size: S, after the first bug is fixed
- Files: dashboard/src/areas/databases/{NewDatabase,LimitFields,form}
- Test: version 17 + pgvector sends `pgvector/pgvector:pg17` and version 17; `CREATE EXTENSION vector` works after a restart
- Changes what runs for everybody: no

### D128. Own address for Telegram
- Kind: small improvement
- Links: [discussion 5536](https://github.com/Dokploy/dokploy/discussions/5536) (+1, 3 comments)
- Podnest today: `https://api.telegram.org` is fixed (crates/integrations/src/notifications/telegram.rs:39). Where it is blocked, people run Telegram's own bot server, and cannot name it. `Telegram::new` takes the address already.
- Do: An optional field "Address" like in the other providers. The token goes there, so say that.
- Size: S
- Files: crates/integrations/src/notifications/telegram.rs, docs notifications.md
- Test: with the address of a stand-in, the message arrives there; empty means Telegram.
- Changes what runs for everybody: no

### D129. A downloaded PostgreSQL backup looks broken
- Kind: small improvement
- Links: [discussion 3263](https://github.com/Dokploy/dokploy/discussions/3263) (+1, 5 comments)
- Podnest today: The file is in `pg_dump --format=custom` (crates/integrations/src/databases/postgres.rs:151). The docs never name `pg_restore`, and the download window (dashboard/src/areas/backups/Copies.tsx:364-392) says nothing about the format. People who open it in an editor think that it is damaged.
- Do: One line in the window and the docs for each kind: what the file is, and the command that reads it.
- Size: S
- Files: dashboard/src/areas/backups/Copies.tsx, site/src/content/docs/databases/restore.md
- Test: a test that each kind of database has such a line.
- Changes what runs for everybody: no
- Same files as: D108

### D130. The projects page does not say which team a project belongs to
- Kind: small improvement
- Links: [#1991](https://github.com/Dokploy/dokploy/issues/1991) (+1), [#3703](https://github.com/Dokploy/dokploy/issues/3703) (+0)
- Podnest today: `ProjectCard` (dashboard/src/areas/projects/Projects.tsx:87) shows no team, and the page has no filter. Two teams with a project "Website" look the same.
- Do: with more than one team, show the team's name on the card and a team filter.
- Size: S
- Files: dashboard/src/areas/projects/Projects.tsx
- Test: two teams: names and filter show; one team: nothing changes
- Changes what runs for everybody: no
- Same files as: D52, D53, D79

### D131. Two-factor entries all have the same name
- Kind: small improvement
- Links: [#1593](https://github.com/Dokploy/dokploy/issues/1593) (+1)
- Podnest today: the name in the code app is always "Podnest" (`crates/actions/src/areas/two_factor/mod.rs:55`). Two installs with the same email look the same.
- Do: use "Podnest (panel.example.com)".
- Size: S
- Files: `crates/actions/src/areas/two_factor/mod.rs`
- Test: the code address holds the dashboard's address; old codes still work.
- Changes what runs for everybody: no, only new set-ups

### D132. Find requests of a time
- Kind: small improvement
- Links: [#4867](https://github.com/Dokploy/dokploy/issues/4867) (+1), [#4308](https://github.com/Dokploy/dokploy/issues/4308) (+0), [#2047](https://github.com/Dokploy/dokploy/issues/2047) (+0). Sum 1
- Podnest today: The list of requests can be filtered by answer and by the start of the path only (`visitors/Requests.tsx:11-18`). To see a spike of this morning a person has to press "Show more" again and again, 50 at a time.
- Do: `from` and `to` in the query, and the same time fields as in Older logs.
- Size: M
- Files: crates/api/src/routes/request_logs/mod.rs, dashboard/src/areas/visitors/Requests.tsx
- Test: API test on both databases with requests before, in and after the time.
- Changes what runs for everybody: no

### D133. Name a role in Discord when something breaks
- Kind: small improvement
- Links: [#2803](https://github.com/Dokploy/dokploy/issues/2803) (+1)
- Podnest today: `crates/integrations/src/notifications/discord.rs` sends `"allowed_mentions": {"parse": []}` and has one field, the address. So a message never pings anybody. Keeping mentions out of texts is right.
- Do: an optional field "Role ID". For warnings and errors send `content: "<@&ID>"` with `allowed_mentions: {"roles": ["ID"]}`.
- Size: S
- Files: crates/integrations/src/notifications/discord.rs
- Test: the stand-in test: an error names the role, a success does not, and "@everyone" in a text still pings nobody.
- Changes what runs for everybody: no

### D134. The list of one-click services draws all 782 cards at each letter
- Kind: small improvement (suspected to lag on slow machines, not measured)
- Links: [#5860](https://github.com/Dokploy/dokploy/issues/5860) (+0), [#2931](https://github.com/Dokploy/dokploy/issues/2931) (+1), [#1710](https://github.com/Dokploy/dokploy/issues/1710) (+0) = 1
- Podnest today: `Templates.tsx` maps all found ones, each with a link and a picture, and does it again for each letter typed. There is no `useDeferredValue` or `content-visibility` in the dashboard.
- Do: `content-visibility: auto` on the cards and `useDeferredValue` for the search. Perhaps an order "Newest first".
- Size: S
- Files: dashboard/src/areas/templates/Templates.tsx, dashboard/src/ui/Card.tsx
- Test: measure typing with the processor slowed 6 times, before and after.
- Changes what runs for everybody: no, only the page

### D135. An app is offline until its files are uploaded, not only until they are copied
- Kind: small improvement (of a choice: backups are never written to this server's disk on the way, backups/mod.rs)
- Links: [#4000](https://github.com/Dokploy/dokploy/issues/4000) (+0), [#394](https://github.com/Dokploy/dokploy/issues/394) (+23, volume backups, which Podnest has)
- Podnest today: `copy_project` stops the app, the files go straight to the store, and `wake` comes only after the upload (crates/engine/src/backups/make.rs, `Of::Files`). 5 GB over 10 MB/s is more than 8 minutes offline.
- Do: if the disk has clearly enough room, write the encrypted copy to a file first, wake the app, then upload. Else as today. Talk to whoever does the 20 GB job first, it is the same code.
- Size: M
- Files: crates/engine/src/backups/{make,project}.rs
- Test: a store that takes 30 seconds: the app is back after the copy, and the file is gone afterwards
- Changes what runs for everybody: yes, all backups of volumes
- Same files as: D7, D105, D108, D136

### D136. Call an address after a good backup
- Kind: small improvement
- Links: [#1927](https://github.com/Dokploy/dokploy/issues/1927) (+0), [#1359](https://github.com/Dokploy/dokploy/issues/1359) (+0, 8 comments: backups stopped for a month and nobody knew)
- Podnest today: the team is told when a planned backup fails (crates/engine/src/backups/alert.rs). If Podnest itself is down, nobody is told. No address to call in plans.
- Do: an optional address in a plan, called after each good backup, for services such as healthchecks.io.
- Size: S to M (through the same guard for private networks as webhooks)
- Files: crates/actions/src/areas/backups/plans.rs, crates/engine/src/backups/make.rs, PlanForm.tsx
- Test: one call after a good backup, none after a failed one, and a dead address does not fail the backup
- Changes what runs for everybody: no
- Same files as: D7, D11, D108, D135

### D137. Previews for stacked pull requests
- Kind: small improvement
- Links: [#5580](https://github.com/Dokploy/dokploy/issues/5580) (+0), [#6077](https://github.com/Dokploy/dokploy/issues/6077) (+0)
- Podnest today: only pull requests into the app's branch get one (`areas/previews/mod.rs:100`). If **Branch** is empty, `is_none_or` lets pull requests into every branch in, although empty means "the main branch" everywhere else. So the same app behaves differently depending on whether `main` was typed.
- Do: a tick "Also pull requests into other branches", off by default. With it off, treat an empty branch as the main one, which the message from GitHub names (`base.repo.default_branch`). Together with the first find.
- Size: S
- Files: crates/actions/src/areas/previews/{mod,state,actions}.rs, integrations/src/git, dashboard/src/areas/previews
- Test: branch empty and PR into `develop`: none when off, one when on
- Changes what runs for everybody: yes, a little: apps with an empty branch stop getting previews for other targets unless the tick is set. To be safe, set it for those at the update
- Same files as: D12, D35, D36, D38, D72

### D138. Visit opens the free address, also if the app has its own domain
- Kind: small improvement
- Links: [#288](https://github.com/Dokploy/dokploy/issues/288) (+0), [#1396](https://github.com/Dokploy/dokploy/issues/1396) (+0). Sum 0
- Podnest today: Visit, the address in Details and the one on a phone all use `app.url` (`dashboard/src/areas/projects/AppPage.tsx:112,158,188`), which is always the free address (`crates/api/src/routes/services/mod.rs:256`). `PODNEST_URL` already prefers the oldest own domain (`deploy/facts.rs:97`).
- Do: use the same rule as `PODNEST_URL`. Keep the free address for the Domains page, in a field of its own.
- Size: S
- Files: crates/api/src/routes/services, dashboard/src/areas/projects/AppPage.tsx, dashboard/src/areas/domains/AppDomains.tsx
- Test: with an active own domain, Visit leads there; with one that waits, to the free address
- Changes what runs for everybody: no

### D139. Give a deploy started by API its own title
- Kind: small improvement
- Links: [#3378](https://github.com/Dokploy/dokploy/issues/3378) (+0), [#1485](https://github.com/Dokploy/dokploy/issues/1485) (+0)
- Podnest today: `NewDeploy` takes only `commit_sha` and `no_cache` (crates/api/src/routes/deploys/mod.rs:74-79). The secret deploy address reads no body (crates/api/src/routes/hooks/deploy.rs). An image deployed from CI cannot say "release 1.4.2".
- Do: an optional short `title`, shown in the deploy list.
- Size: S
- Files: crates/api/src/routes/deploys, crates/actions/src/areas/deploys, a migration if no column fits, dashboard deploy list
- Test: POST with a title and read it back on both databases; too long gives 400
- Changes what runs for everybody: no

### D140. Setup does not ask for the team's name
- Kind: small improvement
- Links: [#4726](https://github.com/Dokploy/dokploy/issues/4726) (+0)
- Podnest today: dashboard/src/areas/setup/Setup.tsx:18 sends no `team_name`, though the server takes it (crates/api/src/routes/auth/password/mod.rs:70,176). The first team is named after the person.
- Do: one optional field "Team name".
- Size: S
- Files: dashboard/src/areas/setup/Setup.tsx
- Test: fill it in, and the team has that name; leave it empty, and it is as today
- Changes what runs for everybody: only the first setup page

### D141. The menu shows pages a person has no right to
- Kind: small improvement
- Links: [#1165](https://github.com/Dokploy/dokploy/issues/1165) (+0), [#5987](https://github.com/Dokploy/dokploy/issues/5987) (+0)
- Podnest today: `MainMenu` and `SettingsMenu` (dashboard/src/ui/Frame.tsx:112,130) list every area; `Area` (dashboard/src/areas/index.ts:14) has no permission. The server does refuse the data, so this is only clutter.
- Do: an optional `needs` in each area's own file; hide it if the person has it nowhere.
- Size: M
- Files: dashboard/src/areas/index.ts, dashboard/src/ui/Frame.tsx, each area's own entry
- Test: a project-only member does not see Servers; an owner sees everything
- Changes what runs for everybody: no for owners

### D142. A direct button for company login
- Kind: small improvement
- Links: [#4572](https://github.com/Dokploy/dokploy/issues/4572) (+0)
- Podnest today: people type their email first, then the company is looked up (dashboard/src/areas/sign-in/SignInForm.tsx:149, `/sso/find`). That hides company names from strangers, which is a good default.
- Do: a switch "Show on the sign-in page" per company login, off by default.
- Size: M
- Files: crates/api/src/routes/auth/sso, dashboard/src/areas/sign-in, a migration
- Test: off: the public list is empty; on: the button starts the login
- Changes what runs for everybody: no

### D143. Start command fails on images without a shell
- Kind: small improvement
- Links: [#5433](https://github.com/Dokploy/dokploy/issues/5433) (+0), [#1050](https://github.com/Dokploy/dokploy/issues/1050) (+0), [#1040](https://github.com/Dokploy/dokploy/issues/1040) (+0)
- Podnest today: `/bin/sh` replaces the image's own program (`crates/engine/src/deploy/mod.rs:552`). There is no way to give only arguments, such as `tunnel run` for the cloudflared image, which has no shell.
- Do: add a setting "Arguments for the image's own program", sent as the command without an entrypoint. Say clearly when an image has no shell, as `crates/engine/src/commands/mod.rs:170` does.
- Size: M
- Files: `crates/actions/src/areas/services/settings.rs`, `crates/engine/src/deploy/mod.rs`, `dashboard/src/areas/projects/AppFields.tsx`, API description
- Test: real Docker, image without a shell plus arguments goes live.
- Changes what runs for everybody: no, empty by default
- Same files as: D6, D62, D112, D120

### D144. Choose how long a sign-in lasts
- Kind: small improvement
- Links: [#5588](https://github.com/Dokploy/dokploy/issues/5588) (+0)
- Podnest today: always 30 days (`crates/api/src/routes/auth/password/mod.rs:47`).
- Do: one setting for the install: 1, 7, 30 or 90 days. Default stays 30.
- Size: S
- Files: `crates/api/src/routes/auth/`, the install settings
- Test: with 1 day, a session is refused after 25 hours on the test clock.
- Changes what runs for everybody: no

### D145. Own headers for an AI provider
- Kind: small improvement
- Links: [#5576](https://github.com/Dokploy/dokploy/issues/5576) (+0), [#5479](https://github.com/Dokploy/dokploy/issues/5479) (+0)
- Podnest today: the "compatible" provider takes an address and a key only (`crates/integrations/src/ai/compatible.rs:33`).
- Do: allow a few extra headers, saved as secrets.
- Size: S
- Files: `crates/integrations/src/ai/compatible.rs`
- Test: the headers arrive at a test server and never appear in a log or error.
- Changes what runs for everybody: no

### D146. When the sign-in has ended, saving only says "Please sign in."
- Kind: small improvement (seen in code)
- Links: [#4310](https://github.com/Dokploy/dokploy/issues/4310) (+0). Sum 0
- Podnest today: only reading leads to the sign-in page (`dashboard/src/main.tsx:26`, `queryCache`). A failed save has no such step, so the form shows "Please sign in." without a link. And the next read in the background leads away from the page, with everything that was typed.
- Do: a `MutationCache` with the same code `signed_out`: a small window "You were signed out. Sign in in a new tab, then save again." While it is open, reads do not lead away.
- Size: S
- Files: dashboard/src/main.tsx, one small part in dashboard/src/ui (shared: Integrator)
- Test: a save that answers 401 shows the window and keeps the text in the form
- Changes what runs for everybody: yes, for people whose sign-in ended

### D147. Install the dashboard as an app on a phone
- Kind: small improvement
- Links: [#6484](https://github.com/Dokploy/dokploy/issues/6484) (+0). Sum 0
- Podnest today: `dashboard/index.html` has an icon for iPhones, but there is no web app manifest in `dashboard/public`, so a saved page opens as a normal browser tab.
- Do: a static `manifest.webmanifest` (name, colors, `display: standalone`, icons of 192 and 512 pixels). No service worker.
- Size: S
- Files: dashboard/public, dashboard/index.html (check that the server sends the right type: crates/server/src/dashboard.rs)
- Test: the file is served with its type, and Chrome offers to install it
- Changes what runs for everybody: no

### D148. The Tab key in the Compose editor
- Kind: small improvement
- Links: [#4650](https://github.com/Dokploy/dokploy/issues/4650) (+0), [#738](https://github.com/Dokploy/dokploy/issues/738) (+0)
- Podnest today: Compose files, config files and Dockerfiles are typed in a plain `textarea` (`ui/fields.tsx` `TextArea`, used in `compose/Settings.tsx`). Tab leaves the field, and Enter does not keep the indent, which YAML needs.
- Do: in a small `CodeArea`: Enter keeps the indent, Tab adds two spaces, and Escape then Tab leaves the field, for people who use only the keyboard. No editor library.
- Size: S
- Files: dashboard/src/ui/fields.tsx (shared), compose/Settings.tsx, compose/NewCompose.tsx, projects/PastedDockerfile.tsx
- Test: unit test of the text change. Browser test: Escape, Tab moves on.
- Changes what runs for everybody: yes, what Tab does in these fields
- Same files as: D54, D55
