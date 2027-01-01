# What Coolify users ask for, checked against Podnest

Made on 1 January 2027 from **all 4,593 issues** of [Coolify](https://github.com/coollabsio/coolify), open and closed, and the lists
of about **2,350 discussions**. Of each issue the title and the start of the text were read, and the full text where it mattered. Most
discussions were judged by their title, and about 200 were opened. Requests for a single one-click template were left out. Podnest was
read at `main` 80f2d354.

**73 new finds: 32 bugs of ours and 41 wishes.** Another 50 are the same as a find in
[the Dokploy list](requests-dokploy.md). They are in a table of their own, with Coolify's votes, and keep their number D.

"PROVEN" means clear from reading the code. Almost nothing was run: where something was tried, the text says so. So begin each fix with
a failing test, and drop the find if the test passes. "LIKELY" says what is unsure. Votes are added up over the linked entries. GitHub
does not show the votes of some closed discussions, so some sums are low. Only ideas were taken, no code.

Size: S is some hours, M half a day, L more. "For everybody" says whether it changes what runs in every install. A new feature that does
waits on its branch until the beta is out.

## New finds

**Bugs: data and backups**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| C1 | A finished large backup in S3 is called failed and deleted | 0 | S | no |
| C2 | The last good copy outside the server is deleted because a newer one is on the server | 0 | S | yes |
| C3 | A failed planned backup is not tried again until the next planned time, which can be a week | 1 | S to M | yes |
| C4 | "The backup works again" is sent while another plan still fails | 4 | S | yes, only messages |
| C5 | S3 buckets with a default Object Lock refuse every backup | 2 | S | no |
| C6 | A database in a Compose project on another port cannot be backed up while it runs | 0 | S | no |
| C7 | MongoDB 8 stops, or can damage data, on Linux 6.19 to 7.0.13 | 1 | S and a trial | only MongoDB 8 |
| C8 | A volume without a name can become the same as a named one | 0 | S | no |

**Bugs: builds and deploys**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| C9 | A build that hangs on Podnest's own server blocks all deploys there for ever | 1 | S | yes |
| C10 | Browsers keep old pages of a website after a deploy | 0 | S | yes |
| C11 | An app that locks its data folder fails at every deploy after the first | 13 | M | no |
| C12 | A short network fault while getting the code fails the deploy | 2 | S | yes |
| C13 | "Raise the limit": no setting exists for the memory of a build | 4 | M, message alone S | no |
| C14 | An image that does not exist for the server's processor is called "not found" | 1 | S | yes, only a text |
| C15 | Websites built with Nixpacks never show their own 404.html | 0 | S | yes, such websites |
| C16 | A copied app loses quiet times, looking for commits, hang restarts and its disk limit without a word | 0 | S to M | no |

**Bugs: Compose and one-click services**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| C17 | A project whose only open port is not a website never goes live (Minecraft, Terraria) | 0 | M | yes |
| C18 | A service that runs once and ends well makes the whole deploy fail | 1 | M, text alone S | yes |
| C19 | One-click services whose parts share one address by path are broken (Rybbit, OpenPanel, FlarePanel) | 1 | M | no |
| C20 | A one-click service keeps its old address after it gets an own domain | 5 | M, hint alone S | no |
| C21 | A Compose file may have 100 services, but its network has room for about 60 | 0 | S | yes, a check |
| C22 | Network settings such as `internal` are ignored without a note | 4 | S | no, only words |

**Bugs: Git, servers, sign-in and the rest**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| C23 | Renting a server offers systems that Podnest then refuses, after the server is paid | 17 | S | no |
| C24 | An app on a lost server still shows a green "Live" | 0 | S to M | no |
| C25 | A server with only an IPv6 address can be added but never reached | 43 | M, message alone S | check |
| C26 | GitHub's hourly limit looks like a wrong key | 1 | S | yes, only a text |
| C27 | One suspended GitHub installation hides all repositories | 1 | S | yes, a case that fails today |
| C28 | Previews ignore `[skip ci]` | 1 | S to M | no |
| C29 | Sign-in in two tabs: the older tab ends the newer one | 0 | S | yes |
| C30 | The import from Coolify does not say that a path is no longer cut off | 0 | S | no |
| C31 | Harmless database settings are refused because their name contains "password" | 0 | S | no |
| C32 | Env vars with a dot or a dash in the name are refused | 2 | S | check |

**Wanted features**

| No. | Find | Votes | Size | For everybody |
|---|---|---|---|---|
| C33 | A domain for a program that Podnest does not run | 57 | L | no |
| C34 | A base domain of its own for a project or environment | 46 | L | no |
| C35 | Who may open the dashboard, by IP address | 28 | M | no |
| C36 | An app or service on the server's own network (host network) | 22 | L | no |
| C37 | gRPC apps | 21 | M | no |
| C38 | An app that only has scheduled jobs | 15 | M to L | no |
| C39 | See what a scheduled job writes while it runs | 12 | S | yes, small writes |
| C40 | Apply a changed env var without a new build | 11 | M to L | no |
| C41 | Deploy order between apps | 11 | M | no |
| C42 | Keep the `.git` folder for the build | 10 | S to M | no |
| C43 | Deploy a chosen commit now, from the dashboard | 9 | S | no |
| C44 | A status badge for a README | 9 | S | no |
| C45 | Restart only one service of a Compose project | 8 | S to M | no |
| C46 | Load a dump into a database inside a Compose project, or download one | 7 | L | no |
| C47 | Filters on the page with all deploys | 6 | S to M | yes, only a page |
| C48 | The page of an app says on which server it runs | 5 | S | no |
| C49 | Leave own visits and chosen paths out of the visitor numbers | 5 | M | no |
| C50 | The commit in messages about a deploy | 5 | S | yes |
| C51 | Scheduled jobs in containers without a shell | 4 | M to L | no |
| C52 | Several servers behind one public address | 4 | L | no |
| C53 | A message when a server waits for security updates or a restart | 4 | M | no |
| C54 | The certificate of an open database names the address people connect to | 3 | M | no |
| C55 | Reach a server through another one (SSH jump host) | 3 | M | no |
| C56 | Run a scheduled job as another user | 2 | S to M | no |
| C57 | Messages to Matrix | 2 | S | no |
| C58 | A pasted `.env` keeps `${NAME}` as text | 6 | S | no |
| C59 | Trust a company's own certificate authority | 1 | M | no |
| C60 | Backups without a stop for Immich, Supabase and others with their own database image | 1 | S to M | no |
| C61 | A link from a deploy to its commit | 1 | S | yes, only looks |
| C62 | Stop a running build when a newer push arrives | 1 | S | no |
| C63 | An app may take longer than 60 seconds to end | 1 | M | no |
| C64 | An app knows on which server it runs | 1 | S | yes, one env var |
| C65 | An app in a monorepo folder can use the shared packages next to it | 1 | S for a hint, L for a switch | no |
| C66 | Delete an account | 1 | M | no |
| C67 | Say that folders of the server are not in a backup | 0 | S | yes, a text |
| C68 | New people join through the company login without an invite | 0 | M | no |
| C69 | The command before going live may take longer than an hour | 0 | S | no |
| C70 | "Only if one of these changed" in the dashboard for Compose projects | 0 | S | no |
| C71 | Change the SSH key of a server | 0 | M | no |
| C72 | `[no ci]` and `[skip cd]` also skip a deploy | 0 | S | yes |
| C73 | Websites on only one IP address of the server | 0 | S | no |

## Same as in the Dokploy list

Votes are only Coolify's, so add them to the ones there.

| No. | Coolify votes | Coolify entries | What this search adds |
|---|---|---|---|
| D1 | 0 | [8735](https://github.com/coollabsio/coolify/issues/8735), [8097](https://github.com/coollabsio/coolify/issues/8097), [996](https://github.com/coollabsio/coolify/issues/996), [6112](https://github.com/coollabsio/coolify/issues/6112), [9796](https://github.com/coollabsio/coolify/issues/9796) | **Tried here, the loss is real.** `postgres:17-alpine` with a volume at `/var/lib/postgresql`: one table, container removed with `-v` and made again, the table is gone |
| D4 | 20 | [5620](https://github.com/coollabsio/coolify/issues/5620), [11493](https://github.com/coollabsio/coolify/issues/11493), [12719](https://github.com/coollabsio/coolify/issues/12719), [3767](https://github.com/coollabsio/coolify/discussions/3767), [4692](https://github.com/coollabsio/coolify/discussions/4692), [3195](https://github.com/coollabsio/coolify/discussions/3195) | Another 196 votes are for zero downtime as a whole |
| D7 | 8 | [1735](https://github.com/coollabsio/coolify/issues/1735), [3358](https://github.com/coollabsio/coolify/discussions/3358) |  |
| D10 | 0 | [2963](https://github.com/coollabsio/coolify/issues/2963) |  |
| D14 | 0 | [1996](https://github.com/coollabsio/coolify/issues/1996), [5182](https://github.com/coollabsio/coolify/issues/5182), [756](https://github.com/coollabsio/coolify/issues/756), [3667](https://github.com/coollabsio/coolify/issues/3667) | **The same script also fails for good when a file becomes a folder, or the other way round:** every later deploy then ends with an internal error. Tried by running the script |
| D15 | 7 | [2498](https://github.com/coollabsio/coolify/issues/2498), [12388](https://github.com/coollabsio/coolify/issues/12388), [3161](https://github.com/coollabsio/coolify/discussions/3161), [1014](https://github.com/coollabsio/coolify/discussions/1014) | The template `mumble` has no page and no open port, so nobody can reach it even after the fix |
| D16 | 7 | [5182](https://github.com/coollabsio/coolify/issues/5182), [2338](https://github.com/coollabsio/coolify/issues/2338), [4055](https://github.com/coollabsio/coolify/issues/4055), [9525](https://github.com/coollabsio/coolify/issues/9525), [4468](https://github.com/coollabsio/coolify/issues/4468) |  |
| D17 | 11 | [8279](https://github.com/coollabsio/coolify/issues/8279) | The command line tool's own reader does it right: crates/cli/src/env_file.rs |
| D18 | 5 | [6070](https://github.com/coollabsio/coolify/issues/6070), [4722](https://github.com/coollabsio/coolify/issues/4722), [2096](https://github.com/coollabsio/coolify/issues/2096), [2017](https://github.com/coollabsio/coolify/issues/2017) |  |
| D19 | 0 | [6395](https://github.com/coollabsio/coolify/issues/6395) |  |
| D22 | 0 | [12922](https://github.com/coollabsio/coolify/issues/12922) | Real in the templates `capso` and `reef-dev-cluster` |
| D23 | 0 | [12236](https://github.com/coollabsio/coolify/issues/12236) | **Worse for one-click services:** they have no "Only for this domain" at all, so Typebot, Seafile, Shlink and Mautic can never give their second page an own domain |
| D25 | 0 | [12559](https://github.com/coollabsio/coolify/issues/12559), [12103](https://github.com/coollabsio/coolify/discussions/12103) |  |
| D28 | 0 | [4804](https://github.com/coollabsio/coolify/issues/4804), [5218](https://github.com/coollabsio/coolify/issues/5218), [3432](https://github.com/coollabsio/coolify/issues/3432), [1241](https://github.com/coollabsio/coolify/issues/1241) | Two related issues have 16 and 18 comments |
| D32 | 2 | [4230](https://github.com/coollabsio/coolify/issues/4230), [2345](https://github.com/coollabsio/coolify/issues/2345) |  |
| D33 | 0 | [11609](https://github.com/coollabsio/coolify/issues/11609), [12011](https://github.com/coollabsio/coolify/issues/12011) |  |
| D36 | 1 | [9064](https://github.com/coollabsio/coolify/issues/9064), [12869](https://github.com/coollabsio/coolify/issues/12869), [12544](https://github.com/coollabsio/coolify/issues/12544) | Also wanted: a "Most at once" for pull requests, as branches have |
| D38 | 0 | [6503](https://github.com/coollabsio/coolify/issues/6503), [12169](https://github.com/coollabsio/coolify/issues/12169) |  |
| D40 | 4 | [4218](https://github.com/coollabsio/coolify/issues/4218), [6330](https://github.com/coollabsio/coolify/issues/6330) |  |
| D41 | 3 | [7001](https://github.com/coollabsio/coolify/issues/7001), [9126](https://github.com/coollabsio/coolify/issues/9126), [11890](https://github.com/coollabsio/coolify/issues/11890), [911](https://github.com/coollabsio/coolify/issues/911), [6732](https://github.com/coollabsio/coolify/issues/6732) |  |
| D52 | 0 | [6649](https://github.com/coollabsio/coolify/issues/6649) |  |
| D53 | 0 | [7099](https://github.com/coollabsio/coolify/issues/7099), [7397](https://github.com/coollabsio/coolify/issues/7397) |  |
| D54 | 0 | [6444](https://github.com/coollabsio/coolify/issues/6444) |  |
| D57 | 0 | [8772](https://github.com/coollabsio/coolify/issues/8772), [11388](https://github.com/coollabsio/coolify/issues/11388) |  |
| D58 | 0 | [10770](https://github.com/coollabsio/coolify/issues/10770) | Here people miss a button to paste, and keys for phones |
| D59 | 0 | [7803](https://github.com/coollabsio/coolify/issues/7803) |  |
| D62 | 1 | [2866](https://github.com/coollabsio/coolify/issues/2866), [2342](https://github.com/coollabsio/coolify/issues/2342) |  |
| D64 | 9 | [2470](https://github.com/coollabsio/coolify/issues/2470), [6791](https://github.com/coollabsio/coolify/issues/6791), [10824](https://github.com/coollabsio/coolify/issues/10824), [2479](https://github.com/coollabsio/coolify/discussions/2479), [1553](https://github.com/coollabsio/coolify/discussions/1553), [4757](https://github.com/coollabsio/coolify/discussions/4757), [5193](https://github.com/coollabsio/coolify/discussions/5193), [4199](https://github.com/coollabsio/coolify/discussions/4199), [3099](https://github.com/coollabsio/coolify/discussions/3099), [3655](https://github.com/coollabsio/coolify/discussions/3655) | Not counted: 40 votes of a wider wish |
| D66 | 5 | [5956](https://github.com/coollabsio/coolify/discussions/5956), [7000](https://github.com/coollabsio/coolify/discussions/7000) |  |
| D68 | 5 | [2309](https://github.com/coollabsio/coolify/discussions/2309) |  |
| D69 | 16 | [2653](https://github.com/coollabsio/coolify/issues/2653), [5824](https://github.com/coollabsio/coolify/issues/5824), [10736](https://github.com/coollabsio/coolify/issues/10736), [2479](https://github.com/coollabsio/coolify/discussions/2479), [1553](https://github.com/coollabsio/coolify/discussions/1553) |  |
| D70 | 6 | [7068](https://github.com/coollabsio/coolify/issues/7068), [573](https://github.com/coollabsio/coolify/issues/573), [1699](https://github.com/coollabsio/coolify/issues/1699), [1177](https://github.com/coollabsio/coolify/issues/1177), [3083](https://github.com/coollabsio/coolify/issues/3083), [3224](https://github.com/coollabsio/coolify/issues/3224) |  |
| D72 | 15 | [3079](https://github.com/coollabsio/coolify/issues/3079), [136](https://github.com/coollabsio/coolify/issues/136), [1492](https://github.com/coollabsio/coolify/issues/1492) |  |
| D73 | 12 | [6729](https://github.com/coollabsio/coolify/issues/6729), [6405](https://github.com/coollabsio/coolify/issues/6405), [8154](https://github.com/coollabsio/coolify/issues/8154), [9923](https://github.com/coollabsio/coolify/issues/9923), [9455](https://github.com/coollabsio/coolify/issues/9455) |  |
| D74 | 21 | [3954](https://github.com/coollabsio/coolify/issues/3954), [3303](https://github.com/coollabsio/coolify/issues/3303), [7298](https://github.com/coollabsio/coolify/issues/7298), [5675](https://github.com/coollabsio/coolify/issues/5675), [5632](https://github.com/coollabsio/coolify/issues/5632), [2323](https://github.com/coollabsio/coolify/issues/2323) |  |
| D78 | 8 | [2500](https://github.com/coollabsio/coolify/issues/2500), [7001](https://github.com/coollabsio/coolify/issues/7001), [6980](https://github.com/coollabsio/coolify/issues/6980), [4868](https://github.com/coollabsio/coolify/issues/4868), [2490](https://github.com/coollabsio/coolify/issues/2490), [4861](https://github.com/coollabsio/coolify/issues/4861), [5072](https://github.com/coollabsio/coolify/issues/5072), [7089](https://github.com/coollabsio/coolify/issues/7089) |  |
| D79 | 0 | [12982](https://github.com/coollabsio/coolify/issues/12982) | Sorting by name is the smallest step |
| D84 | 3 | [3211](https://github.com/coollabsio/coolify/issues/3211) |  |
| D85 | 2 | [4335](https://github.com/coollabsio/coolify/issues/4335), [12284](https://github.com/coollabsio/coolify/issues/12284), [4084](https://github.com/coollabsio/coolify/issues/4084), [1086](https://github.com/coollabsio/coolify/issues/1086), [2729](https://github.com/coollabsio/coolify/issues/2729), [10855](https://github.com/coollabsio/coolify/issues/10855), [6875](https://github.com/coollabsio/coolify/issues/6875) |  |
| D89 | 12 | [3152](https://github.com/coollabsio/coolify/discussions/3152) |  |
| D93 | 6 | [897](https://github.com/coollabsio/coolify/issues/897) |  |
| D95 | 13 | [4778](https://github.com/coollabsio/coolify/issues/4778), [2699](https://github.com/coollabsio/coolify/issues/2699), [649](https://github.com/coollabsio/coolify/issues/649), [1040](https://github.com/coollabsio/coolify/issues/1040), [1716](https://github.com/coollabsio/coolify/discussions/1716), [3167](https://github.com/coollabsio/coolify/discussions/3167) |  |
| D96 | 4 | [5546](https://github.com/coollabsio/coolify/discussions/5546), [5855](https://github.com/coollabsio/coolify/discussions/5855), [7402](https://github.com/coollabsio/coolify/discussions/7402) |  |
| D98 | 15 | [10399](https://github.com/coollabsio/coolify/discussions/10399) |  |
| D109 | 3 | [9762](https://github.com/coollabsio/coolify/issues/9762), [4402](https://github.com/coollabsio/coolify/issues/4402) |  |
| D114 | 51 | [6070](https://github.com/coollabsio/coolify/issues/6070), [3841](https://github.com/coollabsio/coolify/issues/3841), [2944](https://github.com/coollabsio/coolify/issues/2944), [5921](https://github.com/coollabsio/coolify/issues/5921), [2859](https://github.com/coollabsio/coolify/issues/2859), [12611](https://github.com/coollabsio/coolify/issues/12611), [837](https://github.com/coollabsio/coolify/issues/837), [4339](https://github.com/coollabsio/coolify/discussions/4339), [3188](https://github.com/coollabsio/coolify/discussions/3188), [4049](https://github.com/coollabsio/coolify/discussions/4049) |  |
| D120 | 3 | [1930](https://github.com/coollabsio/coolify/issues/1930), [7181](https://github.com/coollabsio/coolify/issues/7181), [7118](https://github.com/coollabsio/coolify/issues/7118), [258](https://github.com/coollabsio/coolify/issues/258), [2107](https://github.com/coollabsio/coolify/issues/2107) |  |
| D143 | 48 | [3428](https://github.com/coollabsio/coolify/issues/3428), [1689](https://github.com/coollabsio/coolify/discussions/1689) | Far more wanted than it looks there |
| D144 | 5 | [4189](https://github.com/coollabsio/coolify/discussions/4189) |  |
| D147 | 2 | [7723](https://github.com/coollabsio/coolify/discussions/7723), [5423](https://github.com/coollabsio/coolify/discussions/5423) |  |

## Which belong together

Finds in one row change the same files, so one person should do them. The last column names finds of the Dokploy list that
change those files too.

| Finds | Files they share | Also there |
|---|---|---|
| C1, C5 | `integrations/src/backup_stores/s3.rs` | D109 |
| C2, C3, C4 | `engine/src/backups`, `actions/src/areas/backups/keep.rs` | D7, D11 |
| C6, C60 | `integrations/src/databases/inside` | |
| C7, C31 | `integrations/src/databases` | D95 |
| C9, C13 | `engine/src/build_servers`, `engine/src/build/buildkit.rs` | D120 |
| C10, C15 | `engine/src/build/static_site.rs` | |
| C12, C28, C42, C72 | `engine/src/build/source.rs`, `engine/src/previews` | D20, D36, D38 |
| C11, C40, C63 | `engine/src/deploy` | D6, D62, D143 |
| C8, C17, C18, C21, C22 | `actions/src/areas/compose/file.rs`, `engine/src/compose/run.rs` | D4, D13 to D19, D114 |
| C19, C20 | `actions/src/areas/templates/stack.rs`, `engine/src/compose/sites.rs` | D22, D23, D70 |
| C23 | `integrations/src/clouds` | D73 |
| C24, C48 | `dashboard/src/areas/projects`, `dashboard/src/areas/map` | D52, D53 |
| C25, C55, C71 | `engine/src/servers/link.rs`, `install/server/compose.yml` | D40 |
| C26, C27 | `integrations/src/http.rs`, `integrations/src/git/github.rs` | D33, D37, D39 |
| C38, C39, C51, C56 | `engine/src/crons` | D89, D102 |
| C33, C34, C35, C37 | `engine/src/routes/config.rs`, `engine/src/sites.rs` | D28, D70 |
| C32, C58 | `actions/src/areas/env_vars` | D49, D69, D93 |

## Bugs: data and backups

### C1. A finished large backup in S3 is called failed and deleted

- Kind: bug
- Status: PROVEN (the code path; how often it happens depends on the provider. Coolify users saw it with about 20 GB at Hetzner Object Storage)
- Coolify: https://github.com/coollabsio/coolify/issues/12619 (0), https://github.com/coollabsio/coolify/issues/12795 (0). Votes: 0
- Podnest today: `send_parts` ends a multipart upload with `ask_xml(POST uploadId)` (crates/integrations/src/backup_stores/s3.rs:322), which goes through `retry` (s3.rs:256-271). The comment there says that every request can be sent twice; this one cannot.
  - Input 1: the store completes the file, but the answer is lost or takes over 600 s (s3.rs:249). `Http` makes that a `Conflict`, so it is sent again. The upload ID is gone by then, so a store that follows the classic behaviour says 404 NoSuchUpload, which is `NotFound`, and `retry` returns it at once.
  - Input 2: the store says "This multipart completion is already in progress" (Hetzner). That is tried 5 times with pauses of 1+2+4+8 s, then given up, while those issues measured 10 to 27 minutes.
  - Result both times: `put` fails, `save_file` calls `forget` (crates/engine/src/backups/make.rs, `if saved.is_err()`), so the complete file is deleted, the backup is Failed and the team gets an alert. In input 2 the delete can come before the completion, so the whole file then stays in the bucket until the failed row goes after 30 days (`KEEP_FAILED_MS`, keep.rs).
  - Checked: the tests in s3.rs cover 503 on parts and an error inside a 200, none covers a repeated completion. Nothing does a HEAD after an error.
- Change: After a `NotFound` or `Conflict` from the completion, ask HEAD for the key and take it as done if the size is the one that was sent. For "in progress", go on asking for some minutes (up to about 30) before giving up.
- Size: S
- Files: crates/integrations/src/backup_stores/s3.rs
- Test: wiremock as in `taking_parts`: first completion answers 503, the second 404 NoSuchUpload, HEAD gives the right content-length -> `put` is Ok and no DELETE is sent. A second one with another size stays an error.
- For everybody: no (only who uses S3)

### C2. The last good copy outside the server is deleted because a newer one is on the server

- Kind: bug
- Status: PROVEN
- Coolify: no issue asks for exactly this. Closest: https://github.com/coollabsio/coolify/issues/9035 (0), S3 silently gets no new copies. Votes: 0
- Podnest today: `Kept::old` always keeps the newest good backup "because when backups have stopped working, it is the only one left" (crates/actions/src/areas/backups/keep.rs:145-181). But "newest" is by `thing(row)` = service and part (keep.rs:181-183), and never looks at `store_id`.
  - Input: plan A local and plan B to S3, both with keep_days 7. The S3 bucket is over its quota, so uploads fail and deletes still work. After 7 days every S3 copy is expired, the local copy of last night is the newer one, and `tidy` deletes the last copy outside the server. If the server is lost then, nothing is left.
  - Only with an age limit: by count, or by days/weeks/months, failed backups push nothing out.
  - Checked: no test in keep.rs uses two stores (both rows are `bst_1`).
- Change: Add `store_id` to the key of `has_newer` and `has_newer_checked`, so the newest good copy in each place stays. Watch out: a place that a person stopped using then keeps one last copy until they delete it, so do this only while an enabled plan still points to that place.
- Size: S
- Files: crates/actions/src/areas/backups/keep.rs
- Test: two stores, both with an enabled plan, expired row in `bst_2`, newer good row in `bst_1` -> the one in `bst_2` is not in `old()`.
- For everybody: yes

### C3. A failed planned backup is not tried again until the next planned time, which can be a week

- Kind: bug
- Status: PROVEN (from the code, not run)
- Coolify: https://github.com/coollabsio/coolify/discussions/13100, votes 1
- Podnest today: `is_due` (crates/engine/src/backups/schedule.rs:82-98) counts from the newest backup of the plan in ANY state but Queued and Running, so a Failed one counts like a good one. `make` (backups/make.rs, `try_make` error -> BackupState::Failed) does not try again, and the queue only repeats jobs that were interrupted (db/src/queue.rs:278), not ones that returned an error. Input: plan `0 3 * * 0` (weekly), and at 03:00 the other server restarts or the S3 store is down for 5 minutes. Result: one Failed row at 03:00, and the next try is 7 days later. The comment of `start_due` promises catching up only for when Podnest itself was off, and the test `a_plan_makes_missed_backups_once…` (engine/tests/backups.rs:979) covers only that. An alert is sent (backups/alert.rs), so a person who reads it can start one by hand.
- Change: after a failed planned backup, try again after about 10 minutes, 1 hour and 4 hours, if the next planned time is not sooner. One message as today. For an app whose files are copied each try stops the app, so there only if the failure came before the stop (server or store away), or only once.
- Size: S to M
- Files: crates/engine/src/backups/schedule.rs, crates/engine/tests/backups.rs, site/src/content/docs/databases/backups.md
- Test: a store that fails, `start_due` -> Failed. The clock goes 10 minutes on, the store works, `start_due` -> Done, without waiting for the next day. On both databases.
- For everybody: yes (everyone with a backup plan)

### C4. "The backup works again" is sent while another plan still fails

- Kind: bug
- Status: PROVEN
- Coolify: closest are false or misleading backup messages: https://github.com/coollabsio/coolify/issues/6520 (4), https://github.com/coollabsio/coolify/issues/12526 (0), https://github.com/coollabsio/coolify/issues/9088 (0). None is about two plans. Votes: 4
- Podnest today: the alert is found by team, service and database part only, not by plan or place (crates/engine/src/backups/alert.rs:22-48). A success also closes it when it has no plan: `if failed.is_some() && row.plan_id.is_none()` leaves only failures out (alert.rs:29).
  - Input: one database with plan A (local, 02:00) and plan B (S3, 03:00), the usual "one here, one away". The S3 key expires. 03:00: "The backup of shop failed". 02:00 the next night, plan A works: "The backup of shop works again. A new backup was made." 03:00: failed again. So every night one false all-clear and one new alarm. If B runs rarely (weekly), the false all-clear stands for days.
  - "Back up now" to another place, the copy before a restore and the copy before a deploy close it the same way.
  - Two plans for one service are allowed: no check in `CreatePlan` (crates/actions/src/areas/backups/plans.rs), no unique index (m0001_base.sql:382-393), and "New plan" on the plans page offers it. The alert tests (backups_own.rs:633, backups_inside.rs:366) use one plan.
- Change: Put the plan into the rule (such as `backup.failed:<part>:<plan id>`), let only a success of the same plan close it, and name the place in the text. Close open alerts in the old form once, and those of a plan that is deleted or switched off.
- Size: S
- Files: crates/engine/src/backups/alert.rs (and whoever reads the rule's name, such as the dashboard's alert list)
- Test: two plans of Podnest itself in two folders, one folder moved away as in `the_team_hears_once_that_planned_backups_fail_and_when_they_work_again`: after the good backup of the other plan there is exactly one notice.
- For everybody: yes (only the messages change)

### C5. S3 buckets with a default Object Lock refuse every backup

- Kind: bug
- Status: LIKELY (the header is proven to be missing; that Backblaze B2 and Amazon refuse the upload comes from the issues, was not tried here, and Amazon may have relaxed it)
- Coolify: https://github.com/coollabsio/coolify/issues/4774 (2), https://github.com/coollabsio/coolify/issues/12211 (0). Votes: 2
- Podnest today: uploads carry only `x-amz-date`, `x-amz-content-sha256` and `authorization` (crates/integrations/src/aws.rs:44-53, called with no extra headers at s3.rs:220). There is no `Content-MD5` and no `x-amz-checksum-*` anywhere in crates/integrations. B2 answers "Missing required header for this request: Content-MD5", for the small check file as well as for backups. Locked buckets are what people use against ransomware.
- Change: Send a signed `Content-MD5` with each PUT of a file or part. All S3-like servers know it, unlike the newer checksum headers. An md5 crate is already in Cargo.lock.
- Size: S
- Files: crates/integrations/src/backup_stores/s3.rs, crates/integrations/Cargo.toml
- Test: wiremock that answers 400 to a PUT without the right `content-md5`; one small file and one in parts must work. Once by hand with a locked B2 bucket.
- For everybody: no (only who uses S3)

### C6. A database in a Compose project on another port cannot be backed up while it runs

- Kind: bug
- Status: PROVEN for PostgreSQL by reading the script, LIKELY for MongoDB. Not run
- Coolify: https://github.com/coollabsio/coolify/issues/13173 (0, open; there for its standalone databases, where Podnest does not allow another port). Votes: 0
- Podnest today: `psql` and `pg_dump` get no port (crates/integrations/src/databases/inside/postgres.sh:21 and `dump`), so they use the socket of 5432. With `command: postgres -p 5433` that socket is not there and every backup, restore and check of this database fails with "No such file or directory". Only `PGPORT` in the service's own env helps, and nothing says so. `mongosh` and `mongodump` in mongodb.sh also assume 27017. MySQL is fine for the copy (socket), but its `ready` asks TCP 3306.
- Change: Read the port from line 4 of `$PGDATA/postmaster.pid` and export `PGPORT`; for MongoDB, take `--port` from `/proc/1/cmdline`. The trial container keeps `command`, so it needs the same.
- Size: S
- Files: crates/integrations/src/databases/inside/postgres.sh, mongodb.sh, mysql.sh
- Test: in inside.rs, start `postgres:17-alpine` with `-p 5433` and run copy, load and check.
- For everybody: no

### C7. MongoDB 8 stops, or can damage data, on Linux 6.19 to 7.0.13

- Kind: bug
- Status: PROVEN that Podnest does nothing about it (code) and that MongoDB says so (its own docs). Not run by me: this machine has Linux 6.18. LIKELY for the workaround: it comes from the image's maintainer, not from MongoDB.
- Coolify: https://github.com/coollabsio/coolify/discussions/12070 (HeyForm's MongoDB), votes 1
- Why it counts: MongoDB's page https://www.mongodb.com/docs/v8.0/administration/production-notes/ says: 8.0.0-8.0.20 crash about 60 seconds after the start and can corrupt data on 6.19-7.0.13. 8.0.21-8.0.29 and 8.3.0-8.3.8 exit at the start on 6.19 and everything newer. Later ones exit on 6.19-7.0.13, and on Ubuntu's `7.0.0-XX` also until 8.0.37 / 8.3.16. Ubuntu 24.04, which install.sh accepts, offers Linux 7.0 as its HWE kernel (24.04.5). Its usual server kernel is still 6.8, so those servers are fine. 7.0 of MongoDB is not affected.
- Podnest today: the usual version of a new MongoDB is 8.0 (crates/integrations/src/databases/mongodb.rs:211 `versions`, actions/src/areas/databases/mod.rs:203 takes the first). `container` (mongodb.rs, `image: format!("mongo:{}", …)`, line 263) sets only PODNEST_* env vars. Input: create MongoDB 8.0 on such a server. Result: it exits again and again, and `wait` (engine/src/databases/mod.rs) says only "It keeps stopping by itself." A database that works today stops after a kernel update and a restart. Searched crates, templates, install and docs for GLIBC_TUNABLES, rseq, 6.19: nothing. Templates with MongoDB 8 or a floating tag and no workaround: librechat (8), novu and corsfix (8.0.17, the ones that can corrupt), graylog and hyperdx (8.0.29), rocketchat (8.0), heyform (percona 8.3.13), quant-ux and habitica (latest), checkmate (own image, latest).
- Change: for 8.x set the env var `GLIBC_TUNABLES=glibc.pthread.rseq=1` (the official image sets 0). https://github.com/docker-library/mongo/discussions/748: its maintainer names this as the workaround, and a tester ran all versions with it without a crash. Same line in the templates, and move 8.0.17 and 8.0.29 to 8.0.37 or newer. Say the reason in the error. First try it on a real 7.0 kernel. If env is part of the container's fingerprint, every MongoDB restarts once after the update: check that.
- Size: S (plus a trial on a 7.0 kernel)
- Files: crates/integrations/src/databases/mongodb.rs, crates/engine/src/databases/mod.rs (words), templates/catalog/{librechat,novu,corsfix,graylog,hyperdx,rocketchat,heyform,quant-ux,habitica,checkmate}/compose.yaml
- Test: unit test that `container` of 8.0 and 8.3 has the env var and 7.0 has not. By hand: Ubuntu 24.04 with the HWE kernel, MongoDB 8.0 runs for 5 minutes.
- For everybody: only installs with MongoDB 8

### C8. A volume without a name can become the same as a named one

- Kind: bug
- Status: PROVEN (by reading). Rare
- Coolify: https://github.com/coollabsio/coolify/issues/13168 (two volumes without a source share one storage), votes 0
- Podnest today: `- /data` in the service `app` gets the name `app-data` (crates/actions/src/areas/compose/file.rs, `mount`, `("volume", None)`), and nothing looks whether the file has a volume of that name. Input: `services: { app: { image: x, volumes: ["app-data:/var/lib/app", "/data"] } }` with `volumes: { app-data: }`. Result: both places show the same Docker volume, so the two kinds of files mix. Also `/a/b` and `/a-b`, and service `a-b` with `/c` and service `a` with `/b/c`. `ensure_volumes` (engine/src/compose/files.rs:70-116) has one row per name.
- Change: if the name is taken by a volume of the file or by another place, add a part that makes it different, such as a short hash of the service and the path. All other names must stay, or data would seem lost.
- Size: S
- Files: crates/actions/src/areas/compose/file.rs, file_tests.rs
- Test: the file above has two volumes. A file without a clash keeps the name `app-data`.
- For everybody: no. A project that has the clash today gets an empty volume at the unnamed place, so name this in the release notes

## Bugs: builds and deploys

### C9. A build that hangs on Podnest's own server blocks all deploys there for ever

- Kind: bug
- Status: PROVEN (by reading)
- Coolify: https://github.com/coollabsio/coolify/issues/9299, https://github.com/coollabsio/coolify/issues/1642, https://github.com/coollabsio/coolify/issues/4641 (a stuck build "preventing further builds from starting"), votes 1
- Podnest today: a build on a build server ends after an hour (`LONGEST_BUILD`, crates/engine/src/build_servers/mod.rs:55 and :192), but `Place::Here` returns before that, at :177, without any limit. The job loop only sends heartbeats (crates/engine/src/work.rs:154-176), and `solve` and `follow` in build/buildkit.rs have no limit either.
  Input: a Dockerfile with `RUN sleep infinity`, or an `apt-get update` whose connection stalls as in #9299. Result: the deploy stays at "building" for ever. `builds_at_once` is 1 by default (crates/db/src/migrations/m0001_base.sql:201), so every other app and team on that server waits until somebody cancels it. No alert is sent, because nothing failed.
  Also looked in doctor, self_heal and monitoring: none of them looks at long builds.
- Change: give `Place::Here` the same limit of one hour, with a message that says so. Better a setting of the server next to "builds at once" for both places, because some builds do take longer.
- Size: S
- Files: crates/engine/src/build_servers/mod.rs (Compose builds go through it too)
- Test: with a short limit, a build that sleeps ends as failed, and the deploy that waited behind it starts
- For everybody: yes

### C10. Browsers keep old pages of a website after a deploy

- Kind: bug
- Status: LIKELY (the dates and the missing header are clear in the code. Not run, because no Docker daemon was running: that Caddy and nginx send `Last-Modified`, and that Chrome then keeps a page for 10% of its age, is from knowledge of them and of RFC 9111, 4.2.2)
- Coolify: https://github.com/coollabsio/coolify/issues/4027 (static sites have no caching set up), votes 0. The fault itself is Podnest's own
- Podnest today: every source file gets a made-up date between 1990 and 2024, from a hash of its content (crates/engine/src/build/source.rs:39-41, `date_of`, set in `add_folder`). `COPY` keeps it. "Finished files, without a build" serves these files with `file_server` and no `Cache-Control` (crates/engine/src/build/static_site.rs:8-50).
  Input: an `index.html` with the date 2004. Answer: `Last-Modified: 2004`, no `Cache-Control`. A browser may then reuse it without asking for a tenth of its age, here over 2 years. After a redeploy, people who were there before still see the old page when they follow a link or type the address.
  The same happens with a Dockerfile that copies pages into nginx, such as the sample in site/src/content/docs/guides/dockerfile.md, and probably with Railpack for a folder of plain HTML. Files that the build itself writes (Vite's `dist`) have real dates.
  Looked for something that already handles it: no `Cache-Control` or `Last-Modified` for apps in crates/engine/src/routes/config.rs, sites.rs or site_rules (only for pages of Podnest itself), and no test about it. A person can set a header by hand.
- Change: in the static Caddyfile, send `Cache-Control: no-cache` if nothing else is set (the ETag still saves the download). For nginx and others, let Podnest's own Caddy add the same to answers that have `Last-Modified` but neither `Cache-Control` nor `Expires`. Do not go back to real dates: `date_of` says why they are made up.
- Size: S
- Files: crates/engine/src/build/static_site.rs, crates/engine/src/routes/config.rs, crates/engine/tests/build.rs, crates/engine/tests/routes.rs
- Test: deploy a folder with `index.html` and read its headers: `Cache-Control: no-cache` is there. An app that sends its own `Cache-Control` keeps it
- For everybody: yes
- Tried here: `caddy:2-alpine` with a file dated 2004 answers with `Last-Modified: 2004` and no `Cache-Control`. What a browser then does was not tried.

### C11. An app that locks its data folder fails at every deploy after the first

- Kind: bug (with a switch as the repair)
- Status: PROVEN that the old one always keeps running, by reading. LIKELY for the named programs: that Prometheus and Gitea refuse a data folder that is in use is from knowledge of them, not run here
- Coolify: https://github.com/coollabsio/coolify/discussions/7017 (7), https://github.com/coollabsio/coolify/discussions/5478 (2), votes 9
- Podnest today: Input: an app from the image `prom/prometheus` (or Gitea) with a volume, live, then a second deploy. `steps` starts the new container with the same volume while the old one runs (crates/engine/src/deploy/mod.rs, `start_these`, then `check::check`); the old one is only stopped after the switch (crates/engine/src/deploy/switch.rs, `save` -> `sleep_later`, 30 s later). The new one cannot take the lock, crashes 3 times and the deploy fails (crates/engine/src/deploy/check.rs, CRASHES_ALLOWED), every time. Stopping the app by hand first is the only way round. The same for an app that may have only one session, such as a chat bot (reach Nobody): the two overlap for at least the 10 s of the check, although switch.rs itself says two bots would both answer. Checked: no option in AppSettings or DockerOptions (crates/actions/src/areas/services/settings.rs, docker.rs). Compose projects are right already: no overlap with volumes, and `order: stop-first` is read (crates/engine/src/compose/plan.rs:158, compose/file.rs:1126). site/src/content/docs/apps/volumes.md:32 mentions the overlap, without a way to avoid it
- Change: A setting "Stop the old version first" (off). Build, scan and the command before going live stay as they are; then stop the old version, start and check the new one, and start the old one again if the check fails. The same when going back (deploy/rollback.rs). Say in the failure of an app with volumes that this switch may help.
- Size: M
- Files: crates/actions/src/areas/services/settings.rs, crates/engine/src/deploy/{mod,switch,rollback}.rs, crates/engine/src/repo_settings, dashboard/src/areas/projects/AppSettings.tsx, site docs volumes.md, openapi.json
- Test: an app whose start does `flock -n /data/lock` or exits 1, with a volume: the second deploy fails today and goes live with the switch; a broken third one brings the second back
- For everybody: no

A second reader found the same, with these details:

- Kind: feature
- Status: PROVEN missing for apps
- Coolify: https://github.com/coollabsio/coolify/discussions/3387 (4)
- Podnest today: the new container always starts while the old one runs, also with a volume or for a background worker (crates/engine/src/deploy/mod.rs:603-635 starts, the old one ends only after the switch, deploy/switch.rs `save`). volumes.md says both use the volume together. An app that locks its data folder (LevelDB, RocksDB, BoltDB) therefore crashes while the old one holds the lock, and after 3 crashes the deploy fails (deploy/check.rs:20), each time. A job in the app can run twice. Compose has it: `update_config.order: stop-first` (compose/file.rs:1126), and it stops parts with volumes first anyway.
- Change: a switch in the app's settings, off by default: stop the old version, start the new one, and start the old one again if the new one fails.
- Size: M
- Files: crates/actions/src/areas/services/settings.rs, crates/engine/src/deploy/mod.rs, switch.rs, repair, dashboard/src/areas/projects
- Test: an image that takes `flock` on a file in its volume and exits if it is taken: the second deploy works with the switch. A broken new version brings the old one back.
- For everybody: no

### C12. A short network fault while getting the code fails the deploy

- Kind: bug
- Status: PROVEN (there is one try only; how often it happens on real servers is not known)
- Coolify: https://github.com/coollabsio/coolify/issues/5251, https://github.com/coollabsio/coolify/issues/4995, https://github.com/coollabsio/coolify/issues/8004, https://github.com/coollabsio/coolify/issues/6091, https://github.com/coollabsio/coolify/issues/6570, https://github.com/coollabsio/coolify/issues/4318, votes 1 (but 29 comments on the first)
- Podnest today: `fetch` -> `get_commit` (crates/engine/src/build/source.rs:322, 502) runs `git fetch` once. Input: GitHub cuts the transfer ("RPC failed; curl 92 ... early EOF"), or the name is not found for a second. `GitFailure` becomes `Error::invalid`, `steps` returns it and `failed` (crates/engine/src/deploy/mod.rs) ends the deploy. The queue does not run a failed job again (crates/db/src/queue.rs:186). Checked: the waits in crates/engine/src/git/mod.rs (`AGAIN_MS`) only cover the look for the newest commit after a push, before the deploy starts. So a push can find its commit and then still fail for good.
- Change: Try `git fetch` up to 3 times, with waits of some seconds, but only for network faults (early EOF, RPC failed, could not resolve, connection reset, timed out). Never for "no access" or "commit is gone". Say it in the log.
- Size: S
- Files: crates/engine/src/build/source.rs
- Test: a Git server stand-in that cuts the first answer: the fetch works at the second try. One that answers 404 is asked once.
- For everybody: yes
- Downloads of Docker images have the same gap (crates/engine/src/host/registry.rs:141-145).

### C13. "Raise the limit": no setting exists for the memory of a build

- Kind: bug
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/issues/6656 (Next.js build needs 3.6 GB), https://github.com/coollabsio/coolify/issues/7840 (not enough memory to build), votes 4
- Podnest today: a build gets half of the server's memory, at least 1 GB and at most 8 GB (`half_of_memory`, crates/engine/src/deploy/mod.rs:786-798, also for Compose at compose/prepare.rs:232 and build servers at build_servers/mod.rs:186). Nothing else sets `memory_mb`.
  Input: the 3.6 GB build of #6656 on a server with 4 GB. Result: it is killed at 2048 MB, with "The build needed more memory than its limit of 2048 MB. Raise the limit, or build on GitHub." (build/buildkit.rs:732). No such setting exists: looked in `AppSettings`, `UpdateServer`, the API paths, the dashboard, the installer and the docs. People will raise the app's own memory, which does nothing for the build.
- Change: a setting "Memory for a build" of the server, empty means half. Until then, correct the message: name a build server and GitHub.
- Size: M (S for the message alone)
- Files: crates/engine/src/deploy/mod.rs, crates/engine/src/build/buildkit.rs, crates/engine/src/build_servers/mod.rs, crates/engine/src/compose/prepare.rs, crates/actions/src/areas/servers, dashboard/src/areas/servers/ServerSettings.tsx, a migration
- Test: with the setting at 3000, the builder's container gets 3000 MB; a build that runs out of memory gets a message that names only what exists
- For everybody: no (the default stays)

### C14. An image that does not exist for the server's processor is called "not found"

- Kind: bug
- Status: LIKELY (the code is certain; Docker's exact words for its newer image store, the usual one from Docker 29, are from memory: "no matching manifest for linux/arm64/v8 in the manifest list entries: no match for platform in manifest: not found". Try it once on ARM)
- Coolify: https://github.com/coollabsio/coolify/discussions/4263 , votes 1 (6 comments)
- Podnest today: `download` takes every message with "not found" in it for a wrong name or a private image, and says "was not found. Check its name and version. A private image needs a connection to its registry" (crates/engine/src/host/local.rs:1074-1084). No code knows the words "no matching manifest" or "match for platform" (searched all crates). So on an ARM server, a person whose image exists only for Intel looks for a typo or a login. Also nothing warns before a one-click install: a template has no field for processors (crates/actions/src/areas/templates/definition.rs), and the converter's `platform: linux/amd64` (8 templates, such as cyberchef, rallly, joplin) is only left out with a note (crates/actions/src/areas/compose/file.rs `LEFT_OUT`).
- Change: Ask for the platform words first and say "has no version for this server's processor, ARM (arm64)". `servers/processor.rs` has the names already. Later: a mark on templates that only run on Intel.
- Size: S (the mark: M, it needs a look at all images)
- Files: crates/engine/src/host/local.rs, crates/engine/src/servers/processor.rs
- Test: a registry in the test with an image only for another processor; the error names the processor and not the login
- For everybody: yes, only the text of an error

### C15. Websites built with Nixpacks never show their own 404.html

- Kind: bug (small)
- Status: PROVEN for Nixpacks with an output folder; LIKELY for Railpack (Railpack makes its own Caddyfile from RAILPACK_SPA_OUTPUT_DIR, deploy/facts.rs:71; not read)
- Coolify: no exact request. Nearest: https://github.com/coollabsio/coolify/discussions/3250 (16, own nginx settings for a static site)
- Podnest today: crates/engine/src/buildpacks/nixpacks.rs:66 always uses `static_caddyfile(true)`, and static_site.rs:53 then ends `try_files` with `/index.html`. Input: Astro or Docusaurus with output folder `dist` and a `dist/404.html`; visit /nope. Result: the home page with status 200, so search engines index wrong addresses. builds.md documents the fallback to index.html, but not that 404.html is ignored. "Finished files" without the single-page switch does use 404.html.
- Change: if the folder has a `404.html`, do not fall back to index.html.
- Size: S
- Files: crates/engine/src/build/static_site.rs, crates/engine/src/buildpacks/nixpacks.rs
- Test: output folder with index.html and 404.html: /nope gives 404 and that page; without 404.html, still index.html.
- For everybody: yes, for such websites at their next deploy

### C16. A copied app loses quiet times, looking for commits, hang restarts and its disk limit without a word

- Kind: bug
- Status: LIKELY (the code clearly drops them; unsure whether that is wanted. For image updates it is, see image_updates/mod.rs:40-41)
- Coolify: https://github.com/coollabsio/coolify/issues/13148 , votes 0
- Podnest today: `Copy::service` takes over settings, gate, site rules, deploy waits, deploy keys, env vars, source, volumes, crons, tags and notes (crates/actions/src/areas/copies/copy.rs:215-275). These rows in `settings` are not copied: `deploy_times:` (deploy_times/mod.rs:44), `git_polls:` (git_polls/mod.rs:38), `self_heal:` (self_heal/mod.rs:44), `disk_watch:` (disk/mod.rs:35), `log_export:` (log_export/mod.rs:31), `old_logs:` (old_logs/mod.rs:46), `app_sleep:` (app_sleep/mod.rs:40). `warnings` (copy.rs:66-157) does not name them, nor does the docs page (site/src/content/docs/apps/copy-move-export.md:13). Input: copy a project whose app looks for commits every 5 minutes and has quiet times. Result: the copy never deploys a new commit by itself, and its deploys run in the quiet time.
- Change: Copy quiet times, polling, self-heal and the disk limit. For the rest, add a warning that they are off in the copy.
- Size: S to M
- Files: crates/actions/src/areas/copies/copy.rs, one `copy` function in each of those areas, the docs page
- Test: in copies/tests.rs, set each one, copy the project, and expect it in the copy or in the warnings.
- For everybody: no (only when something is copied)

## Bugs: Compose and one-click services

### C17. A project whose only open port is not a website never goes live (Minecraft, Terraria)

- Kind: bug
- Status: PROVEN from the code (not run; no Docker daemon here). LIKELY for how each named game server answers HTTP; Minecraft does not speak it
- Coolify: no issue with this exact fault. Found through https://github.com/coollabsio/coolify/issues/1685 (1 vote, ports of Compose) and https://github.com/coollabsio/coolify/issues/5620 (7 votes, about Minecraft as a service)
- Podnest today: Input: `services: { mc: { image: itzg/minecraft-server, ports: ["25565:25565"] } }` with "Open its ports on the server" on and no pages. `web` is empty, so crates/engine/src/compose/prepare.rs:113-115 takes `guess_web()`, which returns the only service with an open TCP port that is not in a list of database ports (crates/actions/src/areas/compose/file.rs:467-497). crates/engine/src/compose/run.rs:402-404 then asks every page over HTTP, and run.rs:479 accepts only a status below 500. A server without HTTP gives no status, so after 300 seconds the deploy fails with "mc opened port 25565, but did not answer / in 300 seconds." Nobody can say "no page": an empty list means "guess" (StackSettings has no such switch, stack.rs; StackFields.tsx "Without one, Podnest takes the only service with an open port"). The docs (site/src/content/docs/compose/index.md:45) tell people to do exactly this for a game server.
  One-click templates with an empty `web` and one such port take the same way: templates/catalog minecraft (25565), terraria-server (7777), satisfactory (7777), anytype (33010), and mikrotik (8291). Their start test ran outside Podnest (templates/converter/src/check.ts), so it could not see this. Checked: `settle` and `page` in run.rs, `up` and `steps` in mod.rs (both use them), templates/stack.rs `fill` (it keeps the list empty), check.rs SCRIPT: its fourth value "open", where an open port is enough, is only used for private apps, not for Compose.
- Change: When the page was only guessed and its port is open but speaks no HTTP, count it as working and save the version without a page. Also let a person choose "No page for visitors". A page that a person named is checked as today.
- Size: M
- Files: crates/engine/src/compose/prepare.rs, crates/engine/src/compose/run.rs, crates/actions/src/areas/compose/stack.rs (shared choice "no page"), dashboard/src/areas/compose/StackFields.tsx
- Test: crates/engine/tests/compose.rs: a project with `busybox nc -lk -p 7000 -e cat` and `ports: ["7000:7000"]`, no pages, must go live. Plus: a guessed website that answers 500 still fails.
- For everybody: yes (only projects without a named page)

### C18. A service that runs once and ends well makes the whole deploy fail

- Kind: bug
- Status: PROVEN from the code (not run)
- Coolify: https://github.com/coollabsio/coolify/issues/4468 (1 vote; the last part: "the default restart policy is set to unless-stopped, which is not the same as the docker-compose default one which is no ... this also breaks some containers which are migration tasks"), https://github.com/coollabsio/coolify/issues/6591 (0)
- Podnest today: Input: an `app` service and `createbucket: { image: minio/mc, entrypoint: "sh -c 'mc mb ...; exit 0'" }` without `restart`, and nobody waits for it with `service_completed_successfully`. Docker Compose's default is `restart: "no"`, so it runs once. Podnest's default is `Restart::Always` (`#[default]` in crates/actions/src/areas/compose/file.rs, enum Restart). `mark_tasks` (same file) turns only services into tasks that somebody waits for with that condition. So Docker gets `unless-stopped` (crates/engine/src/host/local.rs:827-831), starts it again and again, `look` (run.rs:357-375) sees code 0 but `restart == Always`, and after 10 restarts (CRASHES_ALLOWED, run.rs:39, 366) the deploy fails: "createbucket: The app stopped right after it started with exit code 0." The project cannot go live until the person adds `restart: "no"`, and nothing says so. In the docs, compose/files.md does not name the other default. The template converter knows the problem (templates/converter/src/compose.ts:129 writes `unless-stopped` into every service itself), so templates are not affected by a change of the default for missing keys.
- Change: Keep "missing" apart from "always". A service without `restart` that ends with code 0 counts as done, and is not started again. One that ends with an error is started again as today. Take care: a normal server that got SIGTERM in a reboot can also end with 0 and must come back, so remember in the version that it ended by itself during the deploy. Smallest useful step: let the error say `If it should run only once, add restart: "no"`.
- Size: M (S for the text only)
- Files: crates/actions/src/areas/compose/file.rs, crates/engine/src/compose/run.rs, crates/engine/src/compose/plan.rs, site/src/content/docs/compose/files.md
- Test: crates/engine/tests/compose.rs: `site("one")` plus `once: { image: busybox, command: "true" }` goes live, and repair does not start `once` again.
- For everybody: yes

### C19. One-click services whose parts share one address by path are broken (Rybbit, OpenPanel, FlarePanel)

- Kind: bug
- Status: PROVEN for the routing (and for Rybbit, whose API then answers 404, by the same symptom at Coolify); LIKELY for how much of OpenPanel and FlarePanel stops working (not started here)
- Coolify: https://github.com/coollabsio/coolify/issues/9055 (1)
- Podnest today: `templates/catalog/rybbit/template.json` has two `web` rows with the same `domain` variable: `rybbit`:3002 at `/` and `rybbit_backend`:3001 at `/api`. OpenPanel (`op-dashboard` `/`, `op-api` `/api`, both 3000) and FlarePanel (`dashboard` `/`, `app` `/api`) are the same. All three have `"ok": true` in `templates/checks/`, so they are listed.
  Podnest keeps `path` only as "the page that must answer before a new version counts as working" (`crates/actions/src/areas/compose/stack.rs:28-30`) and never routes by it: `crates/engine/src/compose/sites.rs:120-133` gives every page a host of its own (`<slug>.<apps>` and `<slug>--rybbit-backend.<apps>`) without a path, and the shared variable resolves to the first page with that domain (`crates/actions/src/areas/templates/stack.rs:69-75`).
  Input: install Rybbit. The browser asks `https://rybbit.<apps>/api/...`. Result: it goes to the client on 3002 and not to the backend, so sign-up and login fail. OpenPanel even gets `API_URL=https://<main>/api`, which leads to its dashboard.
  Checked: `sites::of` holds one site per host (`crates/engine/src/sites.rs:39`), so a second row for the same host would replace the first; no Caddy route anywhere takes a page's path. The start tests ask each part at its own published port and use no proxy (`templates/converter/src/check.ts:108-113`), so they did not see it. Among templates that failed their start test, appwrite, freeframe and sim have the same shape.
- Change: When several pages of a template have the same `domain` variable and different paths, make one address with a route per path, longest path first, also at an own domain. Until then, take these three out of the list.
- Size: M
- Files: crates/engine/src/compose/sites.rs, crates/engine/src/sites.rs, crates/engine/src/routes/config.rs (sort by path length), crates/actions/src/areas/templates/stack.rs, crates/actions/src/areas/compose/stack.rs (shared, a field that says what to route)
- Test: a template with two services, both with `domain: main_domain`, paths `/` and `/api`, each answering its own name: `/api/x` must reach the second, `/` the first
- For everybody: no (only those services)

### C20. A one-click service keeps its old address after it gets an own domain

- Kind: bug
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/issues/4250 (4), https://github.com/coollabsio/coolify/issues/7243 (1), https://github.com/coollabsio/coolify/issues/12406 (0), https://github.com/coollabsio/coolify/issues/10777 (0), https://github.com/coollabsio/coolify/issues/3260 (0), https://github.com/coollabsio/coolify/issues/6124 (0). Sum 5
- Podnest today: the address variables of a template are filled in once, with the free address (`crates/actions/src/areas/templates/stack.rs:69-77`). Adding a domain only writes a row and a check job (`crates/actions/src/areas/domains/mod.rs:151-180`); nothing touches the env vars. An update keeps the old one on purpose, because every `make` variable counts as fixed (`crates/actions/src/areas/templates/update.rs:212`).
  Input: install Ghost, Plausible, Fider or WordPress, add `shop.com`, wait until it is live. Result: the page opens at `shop.com`, but `BASE_URL`, `SERVICE_URL_GHOST`, `WP_DOMAIN` and so on still say `<slug>.<apps domain>`, so links, sign-in redirects and CSP point at the free address, also after an update. 497 of the 782 listed templates use their address variable in another value, in the Compose file or in a file.
  Checked: no text in the dashboard's `areas/domains` and `areas/templates` and nothing in the docs says it; the docs say it only for `PODNEST_URL` of apps (`site/src/content/docs/apps/env-vars.md`). A person can repair it by hand: change the address variable under Env vars, then update. Nobody tells them which one.
- Change: When an own domain of a one-click service is live, offer "Use shop.com as the main address": it sets the domain variable of that page and starts the service again, with undo. At the least, show a hint with the name of the variable.
- Size: M (hint only: S)
- Files: crates/actions/src/areas/templates/ (new action), crates/api/src/routes/templates/mod.rs, dashboard/src/areas/domains/AppDomains.tsx, dashboard/src/areas/templates/Installed.tsx, site/src/content/docs/domains/own-domain.md
- Test: install a template with `BASE_URL=${PODNEST_SCHEME}://${main_domain}`, add a domain, use the action: the next version has `BASE_URL=https://shop.com`, and a later template update keeps it
- For everybody: no (only when a person chooses it)

### C21. A Compose file may have 100 services, but its network has room for about 60

- Kind: bug
- Status: PROVEN by reading and arithmetic. Not run; the exact text that Docker answers is not checked
- Coolify: https://github.com/coollabsio/coolify/issues/11725 (Sentry's own Compose project, which has very many services, hits a network limit there), votes 0. Related, already solved in Podnest: https://github.com/coollabsio/coolify/issues/3529
- Podnest today: input: a Compose file with 70 services that stay running, in an empty environment.
  - The file is accepted, because the limit is 100 (crates/actions/src/areas/compose/file.rs:23 and 344).
  - All its containers go into the one network of the environment (crates/engine/src/compose/plan.rs:126, crates/engine/src/host/local.rs:848), which is always a /26 (crates/engine/src/network.rs:24 and 180-190). That is 64 addresses, less the network's own, the last one and the gateway = 61, less one for Caddy, which joins each environment (crates/engine/src/routes/caddy.rs:252) = 60.
  - So the deploy fails at about the 61st container, after the others have started. All apps, databases and projects of an environment share these 60, and an update that runs new containers next to the old ones (crates/engine/src/compose/run.rs, `beside`) needs up to twice as many for a moment.
  - Checked: no check counts the containers of an environment, no text explains it, and no test has that many. docs/design.md:404 names the /26 as a choice, but not this result.
- Change: smallest: before the first container starts, compare the containers that are needed with the free addresses, and say "This environment has room for 60 containers. Put this project in an environment of its own." Also lower the limit of a file to what fits. Larger networks would also touch `bridge_name` and the script `podnest-firewall`, so they are a later job.
- Size: S for the check and the message, L for larger networks
- Files: crates/actions/src/areas/compose/file.rs, crates/engine/src/compose/run.rs, crates/engine/src/network.rs
- Test: a file with 61 services is refused with that text. A unit test for the count with containers that are there already.
- For everybody: yes (only a check)

### C22. Network settings such as `internal` are ignored without a note

- Kind: bug (small)
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/issues/928 (fixed IP in networks, Mailu), votes 0
- Podnest today: the top `networks:` is only an allowed word and is never read (crates/actions/src/areas/compose/file.rs, `read_all`), and in a service only `aliases` counts (`networks`). So `internal: true` (no way to the internet), services on separate networks, `external: true` and `ipv4_address` have no effect, and neither the plan nor the log says so. The head of the file promises: "Every key is either understood, known to be harmless to leave out, or refused." Here a person believes a database has no internet, and it has.
- Change: a note, as for other keys that are left out: "All services of a project share one network, so `internal` … has no effect." Only for internal, external, ipv4_address and for services that share no network.
- Size: S
- Files: crates/actions/src/areas/compose/file.rs, file_tests.rs, site/src/content/docs/compose/files.md
- Test: a file with `internal: true` has the note, a file with a plain `networks: [web]` for all has none.
- For everybody: no, only words

## Bugs: Git, servers, sign-in and the rest

### C23. Renting a server offers systems that Podnest then refuses, after the server is paid

- Kind: bug
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/issues/6729 (7), https://github.com/coollabsio/coolify/issues/6405 (5), https://github.com/coollabsio/coolify/issues/8154 (0, 61 comments): Debian 13 servers that cannot be set up. Votes 12
- Podnest today: every cloud lists ALL Ubuntu and Debian images: crates/integrations/src/clouds/hetzner.rs:254 (`os_flavor` ubuntu|debian), digitalocean.rs (line 221), vultr.rs (line 211), hostinger.rs (about line 297). dashboard OrderServer.tsx:271 shows them all, and the first one is preselected. But crates/engine/src/servers/set_up.sh:22 installs Docker only on "ubuntu 22.04", "ubuntu 24.04" and "debian 12". Input: rent with "Debian 13 x64" (or Ubuntu 26.04, Ubuntu 20.04, Debian 11). Result: the server is bought and paid for, then the check ends with "Docker is missing on this server, and Podnest can install it only on Ubuntu 22.04, ...". Checked: rent.rs `offer` (line 163) only checks that the image still exists; `start_script` is None, so nothing else installs Docker; cloud.rs (action) has no check; the tests of digitalocean.rs drop Debian 13 only because their stand-in gives it no slug.
- Change: one shared function decides which system names/versions set_up.sh can handle, and the clouds list only those. Goes away by itself for the newest two if the next find is done, but old ones (Debian 11, Ubuntu 20.04) stay wrong without the filter.
- Size: S
- Files: crates/integrations/src/clouds/{mod,hetzner,digitalocean,vultr,hostinger}.rs
- Test: options() of each cloud with a stand-in that also lists Debian 13/11 and Ubuntu 26.04/20.04 returns only supported ones
- For everybody: no (only who rents)

A second reader found the same, with these details:

- Kind: bug
- Status: PROVEN for the code path. Not seen with a real account; that the clouds list Debian 13 and newer/older systems today is general knowledge, not checked against their APIs.
- Coolify: https://github.com/coollabsio/coolify/issues/6729 (v7), https://github.com/coollabsio/coolify/issues/4109 (v7), https://github.com/coollabsio/coolify/issues/4765 (v3): "add server" fails on a system that the installer does not know. Votes 17
- Podnest today: "Order one at a cloud host" lists every Ubuntu and Debian image without looking at the version: crates/integrations/src/clouds/hetzner.rs:254, vultr.rs:211, digitalocean.rs:221, hostinger.rs:299. The dashboard shows them all (dashboard/src/areas/servers/OrderServer.tsx:271), `RentServer::preview` checks nothing about the image (crates/actions/src/areas/servers/cloud.rs), and `offer()` only asks if the image still exists (crates/engine/src/servers/rent.rs:163). After the order, crates/engine/src/servers/set_up.sh:22 refuses all but Ubuntu 22.04, 24.04 and Debian 12: "Docker is missing on this server, and Podnest can install it only on ...". These images have no Docker, so the person pays for a server that never works. Input: a cloud that lists "Debian 13"; choose it, buy, and the check fails. Searched providers, actions, API route and dashboard for a version filter: none.
- Change: One shared list of supported systems in crates/integrations/src/clouds, used by all four providers to leave out the others (Hetzner `debian-13`, DigitalOcean `debian-13-x64`, names at Vultr and Hostinger). Grows with the next find.
- Size: S
- Files: crates/integrations/src/clouds/{mod,hetzner,digitalocean,vultr,hostinger}.rs
- Test: in each provider's `options` test, add a Debian 13 image to the stand-in's answer and expect it is not offered
- For everybody: no (only who rents a server)

### C24. An app on a lost server still shows a green "Live"

- Kind: bug
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/issues/12946 (0). Votes 0
- Podnest today: dashboard/src/areas/projects/words.ts:6 `stateOfApp` looks only at `live_deploy_id`, `stopped` and the newest deploy; templates/words.ts:217 `stateOf` and map/facts.ts:56 `statusOf` do the same; databases get `State::Running` from the last job (crates/actions/src/areas/databases/overview.rs:172). None of them reads `servers.status`. Input: an app on a second server whose power is off for 2 minutes, `servers.status` = "offline". Result: its page, its project (ProjectPage.tsx:149) and the map show a green "Live". The truth is only under Servers, in Alerts, in the doctor and on the app's timeline. Uptime checks do not help either: monitoring/sites.rs:94 skips apps on lost servers. What is right already: the page of apps on several servers (spread/servers.ts:19) and the single parts of a Compose project, which are asked live.
- Change: in these functions, if the service's server is offline, show "Server does not answer" with the look `failed`. The dashboard already loads the servers (`useServers`).
- Size: S to M
- Files: dashboard/src/areas/{projects/words.ts,projects/AppPage.tsx,projects/ProjectPage.tsx,map/facts.ts,templates/words.ts,databases}, perhaps one field `server_lost` in the service and database answers, for people who may not see servers
- Test: unit tests of the word functions with an offline server; API test with a server set to offline
- For everybody: no (one server: never offline this way)

### C25. A server with only an IPv6 address can be added but never reached

- Kind: bug
- Status: LIKELY (read from the compose file and Docker's documented default; not tried on a machine with IPv6)
- Coolify: https://github.com/coollabsio/coolify/issues/2484, votes 43 (the most voted entry of this slice)
- Podnest today: `check_host` accepts an IPv6 address (crates/actions/src/areas/servers/mod.rs, `host.parse::<IpAddr>()`), and the code is made for it (crates/engine/src/servers/set_up.rs `front` writes `[host]:443`; rent.rs:228 falls back to the IPv6 address). But engine, which opens the SSH connection (crates/engine/src/servers/link.rs `dial`), runs in the networks `engine` and `database` (install/server/compose.yml:67 and :127), and neither has `enable_ipv6`. Docker then gives the container no IPv6 route. Input: add `2001:db8::1`; the check ends with "The server ... does not answer on port 22. Is it running, and does its firewall let Podnest in?" (link.rs:133), which sends the person looking in the wrong place. The same for a name with only an AAAA record. Known gaps in docs/status.md name IPv6 only for apps and visitors, not for servers; the page about adding a server does not mention it.
- Change: Give the network `engine` `enable_ipv6: true`. Must be tried first: a host where IPv6 is switched off in Linux, and an update of an install whose network exists already. If that is too much before the beta: refuse or explain it in plain words when the address is IPv6 and engine has no way out over IPv6. For copies of an app on such a server, Caddy's network `podnest` needs it too.
- Size: M (S for only the clear message)
- Files: install/server/compose.yml, install/server/podnest-admin, install/tests/on-server.sh; or crates/engine/src/servers/link.rs and site/src/content/docs/servers/add-a-server.md
- Test: on a host with IPv6, from the engine container connect to an SSH server that listens only on IPv6; plus install and update on a host with IPv6 disabled
- For everybody: yes for the network, no for the message

### C26. GitHub's hourly limit looks like a wrong key

- Kind: bug
- Status: PROVEN (the wrong text; how often anybody reaches the limit is unknown)
- Coolify: https://github.com/coollabsio/coolify/issues/6296, votes 1
- Podnest today: crates/integrations/src/http.rs:87 maps every 403 to "GitHub refused the sign-in details. Check that they are right and allow this." GitHub answers its rate limit with 403 (or 429) and `x-ratelimit-remaining: 0`. So a person is sent to change a key that is fine, a deploy fails with that reason, and because it is `Error::Invalid`, `health::answered` (crates/actions/src/areas/git/health.rs) marks the connection as failing. Only a 429 gets the right text. Checked: no "ratelimit" in the Git code or http.rs.
- Change: In `execute`, treat a 403 with `x-ratelimit-remaining: 0` or `retry-after` like a 429, and say when to try again if `x-ratelimit-reset` is there.
- Size: S
- Files: crates/integrations/src/http.rs
- Test: a stand-in answers 403 with `x-ratelimit-remaining: 0`: the error is a conflict and says "fewer requests"; a plain 403 stays as it is.
- For everybody: yes (only the text and the state of a connection)

### C27. One suspended GitHub installation hides all repositories

- Kind: bug
- Status: LIKELY (the code clearly stops at the first error; that GitHub answers 403 for a suspended installation is from its docs, not tried)
- Coolify: no exact issue; the same symptom is https://github.com/coollabsio/coolify/issues/10174, votes 1
- Podnest today: `GitHub::repos` (crates/integrations/src/git/github.rs:452, `Installation` at 165) asks for a token for every installation of the app and uses `?` on each. `struct Installation` reads only `id`, not `suspended_at`. Input: the app is installed on `acme` and on `old-org`, and `old-org` suspended it. GitHub answers 403 for that token, http.rs `execute` turns it into "GitHub refused the sign-in details", and the whole list fails, also for `acme`. `list_repos` (crates/api/src/routes/git/mod.rs:53-66) then marks the connection as failing (`health::answered`). It needs an app on more than one account. The app that Podnest makes is private to one account, so this hits only apps made by hand or made public later. Checked: "suspend" is nowhere in the Git code.
- Change: Read `suspended_at` and skip those. Skip one installation that refuses if another one works; fail only if all do.
- Size: S
- Files: crates/integrations/src/git/github.rs
- Test: a stand-in with two installations, one with `suspended_at` and a 403 for its token: the other one's repositories are listed.
- For everybody: yes, but it only changes a case that fails today

### C28. Previews ignore `[skip ci]`

- Kind: bug (small; a feature for the title)
- Status: PROVEN for the code. Whether previews should obey is a choice, the docs do not say
- Coolify: https://github.com/coollabsio/coolify/discussions/3037 , https://github.com/coollabsio/coolify/issues/10870 , votes 1
- Podnest today: `says_skip` is asked only for the app's own branch (crates/engine/src/git/mod.rs:163). A pull request goes to `previews::received` (crates/actions/src/areas/previews/mod.rs), which looks at `pulls` and the target branch only, never at title or commit; previews of branches neither (crates/engine/src/previews/branches.rs `look`/`update`). Input: a pull request "Fix typo [skip ci]", or a push with that text to an open one. Result: a full build and a running copy, out of at most 10. The list of words is build/source.rs:283.
- Change: No new preview if the title of the pull request or the newest commit has one of the words, or `[skip preview]`; an open one keeps its version. The title is in the message already; only the commit needs a look at the Git host.
- Size: S for the title, M with the commit
- Files: crates/actions/src/areas/previews/mod.rs, crates/engine/src/previews/{pulls,branches}.rs, site/src/content/docs/apps/previews.md. Goes together with the finds about previews in git.md
- Test: a signed message "opened" with the title "x [skip preview]" makes no preview; without it, one
- For everybody: no (only where previews are on)

### C29. Sign-in in two tabs: the older tab ends the newer one

- Kind: bug
- Status: PROVEN (by reading; not run)
- Coolify: https://github.com/coollabsio/coolify/issues/13030, votes 0
- Podnest today: both sign-in flows keep only one cookie, and the answer of an older tab destroys the still valid newer sign-in.
  - Google/GitHub/OIDC "sign in with": `callback` always adds an empty cookie, also after a wrong state (crates/api/src/routes/auth/sign_in_with/flow.rs, `callback`, "if let Ok(done_with_it) = cookie("")"). The wrong state itself is refused in `finish` (`Callback::new(...).map_err(|_| Problem::Expired)`) before `once.use_up`, so only the cookie is lost.
  - Company login (OIDC and SAML): `finish` calls `waiting::take(token)` before the state or the SAML request is compared (crates/api/src/routes/auth/sso/sign_in.rs:352, sso/waiting.rs `take` removes it), and clears the cookie after any refusal (sign_in.rs, `done_with_it`).
  - Input: open /sign-in in tab A and B, press the provider's button in A, then in B, finish A, then finish B. Result: A "expired" (or "refused"), B "expired" too, although B was the newest and never used.
  - Checked: `Callback::new` (integrations/src/sign_in/mod.rs:53) only compares; crates/api/tests/sso/main.rs:600 tests a wrong state is refused, nothing tests that the right one still works after it.
- Change: on a wrong state, refuse but keep the cookie and the waiting entry. For company login, compare the state before taking it out. Each right state must still work only once. For SAML the answer's request id is only known after the helper checked it, so that half can stay as it is.
- Size: S
- Files: crates/api/src/routes/auth/sign_in_with/flow.rs, crates/api/src/routes/auth/sso/sign_in.rs, crates/api/src/routes/auth/sso/waiting.rs, crates/api/tests/sign_in_with.rs, crates/api/tests/sso/main.rs. Needs a review by someone else (sign-in).
- Test: start twice with the same browser, send the first state back (refused), then the second (signed in), then the second again (refused).
- For everybody: yes, for everyone who uses such a sign-in. Small.
- Needs a review by another thread (sign-in).

### C30. The import from Coolify does not say that a path is no longer cut off

- Kind: bug
- Status: LIKELY (the Podnest side is clear. Unsure: that Coolify sends `is_stripprefix_enabled` in what the import reads. That it is on by default is from knowledge of Coolify, not checked in its code)
- Coolify: https://github.com/coollabsio/coolify/issues/4206, https://github.com/coollabsio/coolify/issues/3895, https://github.com/coollabsio/coolify/issues/2105 show the setting; votes 0
- Podnest today: Coolify takes the path of a domain away before the app sees the request (`stripprefix` / `handle_path`). Podnest passes it on whole: `route` only matches the path (`crates/engine/src/routes/config.rs`, `matching["path"]`), and nothing in the repository sets `strip_path_prefix`. The import keeps the path without a word (`crates/api/src/routes/imports/coolify/describe.rs:579` `domains`; the notes in `around`, line 393, do not name it; `is_stripprefix_enabled` is not in `fields.rs`). The import from Dokploy does say it (`imports/dokploy/describe.rs:665`, `stripPath`). Input: a Coolify app at `https://shop.com/api` that answers `/users`. Result: after the import `/api/users` reaches the app as `/api/users` and is a 404, and the report says nothing.
- Change: Add the same note as for Dokploy when an imported address has a path other than `/` and the setting is not off.
- Size: S
- Files: crates/api/src/routes/imports/coolify/describe.rs, fields.rs
- Test: describe/tests.rs: `https://a.example/api` gives a note about the path; `https://a.example` gives none
- For everybody: no (only the import)

### C31. Harmless database settings are refused because their name contains "password"

- Kind: bug
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/issues/4866, votes 0
- Podnest today: crates/integrations/src/databases/options.rs:14 refuses every name that contains `password`. So `mysql-native-password = ON`, which MySQL 8.4 needs for old clients, is refused with "can hold a secret". So are `password_encryption` (PostgreSQL), `default_password_lifetime` and `validate_password.policy` (MySQL). None of them holds a secret. There is no list of exceptions: `Rules::whole` is only asked in `keeps`, after this check. No test names one of these.
- Change: a short list of whole names that are allowed although they contain "password".
- Size: S
- Files: crates/integrations/src/databases/options.rs
- Test: these names pass, `requirepass_password`, `primary_conninfo` and `masterauth` are still refused.
- For everybody: no

### C32. Env vars with a dot or a dash in the name are refused

- Kind: bug
- Status: PROVEN that they are refused. LIKELY that this is not on purpose: the builder accepts them, but no comment gives a reason for the stricter rule
- Coolify: https://github.com/coollabsio/coolify/issues/3639 (2)
- Podnest today: `check_name` (crates/actions/src/areas/env_vars/mod.rs:585-597) allows only letters, digits and `_`; the dashboard has the same rule (env-file.ts:15). An app from the image `elasticsearch` needs `discovery.type=single-node`, and that answers "Use only the letters A to Z, digits and _". The import leaves such a variable out with a note (imports/create.rs:725-752). Docker takes these names, and the build explicitly allows `.` and `-` (engine/src/build/mod.rs:390-399; railpack.rs:33 handles the dot). The way out today is a Compose project with the name written in the file.
- Change: allow `.` and `-` after the first character, in the action and the dashboard.
- Size: S
- Files: crates/actions/src/areas/env_vars/mod.rs, dashboard/src/areas/projects/env-file.ts, both tests. Look at cli/src/dev.rs and compose_export for places that write names into a shell
- Test: create `discovery.type`, deploy, and see it in `docker inspect`; `a b`, `a=b` and `2a` are still refused
- For everybody: yes (only allows more)

## Wanted features

### C33. A domain for a program that Podnest does not run

- Kind: feature
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/discussions/1483 (33 votes), https://github.com/coollabsio/coolify/discussions/2558 (22 votes, 10 comments). Votes: 55
- Podnest today: `SiteTarget` is only App, Dashboard, Deploys, Redirect or Page (crates/engine/src/routes/mod.rs:47-62). The API has no route for a site without a service (domains are all under /services/{id}/domains), and `redirect_to` sends the browser away. Podnest owns ports 80 and 443, so a home server's other machines need a proxy app of their own in between.
- Change: A kind of site with an address such as `http://192.168.1.20:8123`, with HTTPS, login gate and site rules. Only an Owner of the install may make one, because it lets visitors into the server's own network. Never allow the server itself, Podnest's networks or cloud metadata addresses.
- Size: L (needs a security review)
- Files: crates/engine/src/routes/mod.rs, config.rs, sites.rs, a new area in crates/actions and crates/api, a page in dashboard
- Test: a site leads to a web server outside Podnest's networks; 127.0.0.1, 169.254.169.254 and Podnest's own containers are refused, also through a name; a Member may not make one.
- For everybody: no

A second reader found the same, with these details:

- Kind: feature
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/discussions/5204 , https://github.com/coollabsio/coolify/discussions/4059 , votes 2 (9 comments)
- Podnest today: Caddy holds ports 80 and 443, and a domain always belongs to a service (`CreateDomain.service_id`, crates/actions/src/areas/domains/mod.rs). A site leads to an app, a redirect or a page (`SiteTarget`, crates/engine/src/routes/config.rs); redirects send the visitor elsewhere (site_rules/redirects.rs). A small proxy as an app does not help, because apps cannot reach the server's own programs (install/server/podnest-firewall, chain PODNEST-HOST: only 80 and 443) and `host-gateway` is refused (services/docker.rs). So Mailcow or Syncthing on the same server cannot get a name with HTTPS next to Podnest.
- Change: A service without a container: a domain that leads to `address:port`, for the Owner of the install only, because it opens something inside the server's network. Never to Podnest's own ports or a cloud's key address.
- Size: L (new kind of target, its rights, safety review)
- Files: crates/actions/src/areas/domains, crates/engine/src/{sites.rs,routes/config.rs}, dashboard/src/areas/domains
- Test: a program on the host answers under a name through Caddy; a team that is not the install's own is refused; 169.254.169.254 and Podnest's ports are refused
- For everybody: no
- Needs a safety review.

### C34. A base domain of its own for a project or environment

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/issues/2391 (15), https://github.com/coollabsio/coolify/issues/174 (3, previews below the app's own domain). Sum 18
- Podnest today: all free addresses, also those of previews, are below the one `apps_domain` of the install (`crates/engine/src/sites.rs:71-76`, `crates/engine/src/compose/sites.rs:115-133`, `crates/actions/src/areas/previews/mod.rs:163-183`). A star such as `*.dev.shop.com` leads to one app, not to all apps of an environment. Certificates for a star through a DNS account exist already (`crates/engine/src/domains/star.rs`).
- Change: Let an Admin set a base domain for a project or environment. New apps and previews there get `<slug>.<base>` next to the free address, with the certificate of the star. Uses the proof and star code that is there.
- Size: L
- Files: crates/actions/src/areas/environments or projects, crates/engine/src/sites.rs, crates/engine/src/compose/sites.rs, crates/engine/src/deploy/facts.rs, crates/engine/src/domains/star.rs, dashboard project settings
- Test: an environment with the base `dev.shop.test` and two apps: both answer at `<slug>.dev.shop.test`, and an app of another environment does not
- For everybody: no

A second reader found the same, with these details:

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/discussions/3626 (25), https://github.com/coollabsio/coolify/discussions/3276 (3); 28
- Podnest today: one `apps_domain` per install (crates/core/src/config.rs:17, crates/actions/src/areas/system/domains.rs:32). Every free address is `<slug>.<apps_domain>` (deploy/facts.rs `address`, compose/stack.rs:44). A star such as `*.shop.com` exists, but leads to one app.
- Change: let an Owner give a project or environment another domain for its free addresses, such as `*.internal.example.com`.
- Size: L
- Files: domains and environments areas, crates/engine/src/sites.rs, deploy/facts.rs, compose/stack.rs, previews, dashboard settings
- Test: two environments with different domains; each app answers at its own and not at the other.
- For everybody: no

### C35. Who may open the dashboard, by IP address

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/discussions/4272 (4), https://github.com/coollabsio/coolify/discussions/4031 (11, only inside a private network); 15
- Podnest today: IP rules exist only for apps (crates/actions/src/areas/site_rules, `allow_ips`). The dashboard's route has none (crates/engine/src/routes/config.rs:325). The server's firewall cannot do it, because apps share port 443.
- Change: an optional list for the dashboard. Webhooks, deploy hooks and the login gate must stay open. Refuse a list without the caller's own address, and let `podnest-admin` clear it.
- Size: M
- Files: crates/actions/src/areas/settings, crates/engine/src/routes/config.rs, crates/server/src/admin, dashboard/src/areas/settings
- Test: another address gets 403 on `/` but not on `/api/v1/hooks/github`; `podnest-admin` opens it again.
- For everybody: no
- More votes: https://github.com/coollabsio/coolify/discussions/10332 (12), https://github.com/coollabsio/coolify/discussions/12407 (1).

### C36. An app or service on the server's own network (host network)

- Kind: feature
- Status: PROVEN that it is missing. It was left out on purpose, so the owner has to decide
- Coolify: https://github.com/coollabsio/coolify/issues/1092 (21), https://github.com/coollabsio/coolify/issues/3336 (1), https://github.com/coollabsio/coolify/issues/8528 (0), https://github.com/coollabsio/coolify/issues/5409 (0), votes 22
- Podnest today: refused everywhere. Apps: crates/actions/src/areas/services/docker.rs:1-2 ("none of them gives a right over the server") and its test at line 199. Compose: crates/actions/src/areas/compose/file.rs, `"network_mode"` ends in `self.power(key)`. Ports can be opened, which is enough for most, but not for finding devices at home (Home Assistant), large ranges of ports, or very heavy traffic.
- Change: allow it only with a permission of the first team, as server folders are with `servers.mount` (crates/engine/src/deploy/mod.rs:534), with a clear warning. Such an app gets no address through Caddy at first, and the team firewall rules do not hold for it.
- Size: L (needs a safety review)
- Files: crates/actions/src/areas/services/docker.rs, crates/actions/src/areas/compose/file.rs, crates/core/src/container.rs, crates/engine/src/host/local.rs, crates/engine/src/host/check.rs, dashboard/src/areas/projects/DockerSettings.tsx
- Test: without the permission it is refused, with it the container has the network mode `host`. Another team can never save it.
- For everybody: no
- **The owner has to decide:** it was left out on purpose for safety.

### C37. gRPC apps

- Kind: feature
- Status: PROVEN for the missing switch; the deploy check part is LIKELY (not run against a real gRPC server)
- Coolify: https://github.com/coollabsio/coolify/discussions/2707, 21 votes, 14 comments, asked until July 2026
- Podnest today: `proxy()` in crates/engine/src/routes/config.rs:360-383 sets no `transport`, so Caddy speaks HTTP/1.1 to the app; HTTP/2 without TLS needs `versions: ["h2c"]`. No "h2c" or "grpc" setting in crates, dashboard or docs. `spread/share.rs` builds its own proxies, also without. The deploy check asks with wget over HTTP/1 (engine/src/deploy/check.rs, engine/src/repair/start.rs:51), so a server that speaks only gRPC probably never goes live.
- Change: A choice per domain or app, "The app speaks gRPC (HTTP/2)", off by default. It sets `transport: { protocol: http, versions: ["h2c"] }`, and the deploy check then only looks whether the port is open.
- Size: M
- Files: crates/engine/src/routes/config.rs, routes/mod.rs, sites.rs, spread/share.rs, deploy/check.rs, repair/start.rs, crates/actions/src/areas/services/settings.rs, dashboard/src/areas/projects/AppFields.tsx, openapi.json
- Test: a small gRPC server behind Caddy with TLS: a unary and a streaming call both work, and a normal app's config stays byte for byte the same.
- For everybody: no

### C38. An app that only has scheduled jobs

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/discussions/4613 (9), https://github.com/coollabsio/coolify/discussions/4035 (6); 15
- Podnest today: a scheduled job runs inside the live container, else "is not running, so the command cannot run" (crates/engine/src/crons/place.rs:63-87). A program that ends fails its deploy (`Reach::Nobody`, deploy/check.rs:77). So a repository of scripts needs a dummy start command such as `sleep infinity`. `commands` already starts a fresh copy of an app, but only by hand and from a live version.
- Change: a fourth choice under "Who can open it": only for jobs. Build the image, start nothing, and run each scheduled job in a fresh container as `commands` does.
- Size: M to L
- Files: crates/actions/src/areas/services/settings.rs, crates/engine/src/{deploy,crons,commands}, dashboard/src/areas/projects
- Test: an app whose program ends at once, with a job each minute: the deploy is live, no container runs between jobs, and the job's output is there.
- For everybody: no
- Near to D102 in the Dokploy list.

### C39. See what a scheduled job writes while it runs

- Kind: feature
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/discussions/3152 (same 12 votes; asked again in October and November 2026)
- Podnest today: the output is kept in memory and saved only when the run ends (crates/engine/src/crons/run.rs:128-166, `output.finish`). "Run a command" already shows it live (crates/engine/src/commands/mod.rs:395 saves `output.changed()`).
- Change: Save the hidden output every few seconds while it runs, as commands do. Do it together with Stop.
- Size: S
- Files: crates/engine/src/crons/run.rs, output.rs, the jobs page in dashboard
- Test: a job prints a line, then sleeps; the line is in the API before it ends, with secrets hidden.
- For everybody: yes, a few more small writes while a job runs
- Do it together with D89 (stop a job).

### C40. Apply a changed env var without a new build

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/issues/5748, https://github.com/coollabsio/coolify/issues/10226, https://github.com/coollabsio/coolify/issues/2745, votes 11
- Podnest today: "Restart" (`RestartApp`, crates/actions/src/areas/deploys/power.rs) makes the container of the live version again with the values it was built with; `renew` (crates/engine/src/deploy/stores.rs) only refreshes database addresses. A changed env var that only the running app reads needs "Deploy now" (dashboard/src/areas/pending-changes), which sends no commit, so `CreateDeploy` gets the newest commit of the branch and builds it. That takes minutes, and it can also publish code that nobody meant to publish yet. Checked: no action or route does it; docs/apps/env-vars.md says "The next deploy uses what you change".
- Change: If all waiting changes are env vars that the build does not use, offer "Apply without building": a new deploy row with the image and commit of the live version and today's env, through the usual start, check and switch.
- Size: M to L (images are named after their deploy, so cleaning up must know that two versions share one)
- Files: crates/actions/src/areas/deploys/, crates/engine/src/deploy/, crates/api/src/routes/, dashboard/src/areas/pending-changes/
- Test: change a runtime env var while the branch has a newer commit, apply: the app shows the new value, still the old commit, and no build ran. A build-time env var is refused with the reason.
- For everybody: no (a new button)

### C41. Deploy order between apps

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/discussions/2784 (10)
- Podnest today: "deploy everything in an environment" queues all apps by ID, with no order (crates/actions/src/areas/deploys/all/mod.rs:63-68). `deploy_waits` only waits for tests at GitHub.
- Change: an app can name others in its environment that must be live first, when both are deployed by the same push or by "deploy all".
- Size: M
- Files: crates/actions/src/areas/deploys, deploy_waits, crates/engine/src/deploy, dashboard/src/areas/deploy-waits
- Test: web waits for api; api fails; web is not deployed and says why. A circle is refused.
- For everybody: no

### C42. Keep the `.git` folder for the build

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/issues/6241 (closed as not planned), votes 0, 11 comments
- Podnest today: `fetch` always removes `.git` before the build (crates/engine/src/build/source.rs:345), and there is no setting. Tools that run `git rev-parse` or `git describe` in the build fail (Sentry's plugin, version stamps). `PODNEST_COMMIT` and `PODNEST_BRANCH` help only if a person changes the build.
- Change: A tick "Keep the Git folder", off by default. The sign-in is in a temporary file and not in `.git/config`, so no token gets in. The history is 1 commit deep, so the text must say that `git describe` finds no older tags. Never for finished static files, or visitors could read it. Low priority.
- Size: S to M
- Files: crates/engine/src/build/source.rs, crates/engine/src/deploy/mod.rs, crates/actions/src/areas/services/, dashboard/src/areas/projects/AppFields.tsx
- Test: with the tick, a Dockerfile with `RUN git rev-parse HEAD` builds and no token is in `.git`; without it, there is no `.git`.
- For everybody: no

A second reader found the same, with these details:

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/discussions/4570 (6)
- Podnest today: crates/engine/src/build/source.rs:345 always removes `.git`, so a build that runs `git rev-parse HEAD` or `git log` fails. PODNEST_COMMIT gives the ID, but not the date.
- Change: a switch in the app, off by default, that keeps the (shallow) `.git` without any login in it. Or smaller: also give PODNEST_COMMIT_TIME.
- Size: S
- Files: crates/engine/src/build/source.rs, crates/actions/src/areas/services/settings.rs, dashboard
- Test: Dockerfile with `RUN git log -1 --format=%cI` works with it on; no token is in `.git/config`.
- For everybody: no

### C43. Deploy a chosen commit now, from the dashboard

- Kind: feature (tiny)
- Status: PROVEN missing in the dashboard only
- Coolify: https://github.com/coollabsio/coolify/discussions/5097 (4), https://github.com/coollabsio/coolify/discussions/2924 (5, by webhook); 9
- Podnest today: the API and CLI take `commit_sha` (crates/api/src/routes/deploys/mod.rs:74, crates/cli/src/daily.rs:238), and so does a planned deploy (dashboard deploy-times/PlanForm.tsx:31). The dashboard can only deploy the newest commit or one deployed before (deploys/OneDeploy.tsx:237). A deploy hook always takes the newest (crates/api/src/routes/hooks/deploy.rs, `CreateDeploy::new(.., None)`).
- Change: a field "Commit" beside Deploy. Leave hooks as they are, since a key can do it.
- Size: S
- Files: dashboard/src/areas/deploys
- Test: type an older commit that was never deployed; that one goes live.
- For everybody: no

### C44. A status badge for a README

- Kind: feature
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/discussions/2312, 9 votes
- Podnest today: no badge in routes, actions or dashboard (searched badge, shields, svg). Public status pages exist (/status/{id}) and hold the needed state.
- Change: `/status/{id}/badge.svg` for a public status page, drawn by Podnest itself and off until the page exists.
- Size: S
- Files: crates/api/src/routes/status_pages/mod.rs, the status page settings in dashboard
- Test: the SVG says up or down as the page does, needs no sign-in, and a deleted page gives 404.
- For everybody: no

### C45. Restart only one service of a Compose project

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/discussions/6340 (4), https://github.com/coollabsio/coolify/discussions/6324 (3), https://github.com/coollabsio/coolify/discussions/6931 (1), votes 8
- Podnest today: `RestartCompose` knows only the project (crates/actions/src/areas/compose/power.rs:118-137). It saves one `restarted_at`, which goes into the fingerprint of every container (crates/engine/src/compose/plan.rs:278), so the database and the queue restart with the one that hangs. (A redeploy is fine: it leaves services alone whose image and settings are the same, compose/run.rs `is_right`, so the other half of 6340 works.)
- Change: An optional `part` for the restart, saved as the time of that service only, and a button at each service.
- Size: S to M
- Files: crates/actions/src/areas/compose/{power,stack}.rs, crates/engine/src/compose/{version,plan}.rs, crates/api/src/routes/services/mod.rs, dashboard/src/areas/compose/ComposePage.tsx, openapi.json
- Test: restart `web` of a project with `db`: the container of `db` keeps its ID
- For everybody: no

### C46. Load a dump into a database inside a Compose project, or download one

- Kind: feature
- Status: PROVEN that it is missing
- Coolify: https://github.com/coollabsio/coolify/issues/2501 (4, WordPress), https://github.com/coollabsio/coolify/issues/5050 (2, Supabase), https://github.com/coollabsio/coolify/issues/7529 (0), https://github.com/coollabsio/coolify/issues/6473 (0). Votes: 6
- Podnest today: "Load a file" is refused for everything that is not a database of its own: "Only a database can read such a file." (crates/actions/src/areas/backups/import.rs:78; the action has no `part`). Downloading such a backup is refused too, "because no other program can read it" (crates/actions/src/areas/backups/download.rs:62-66). So whoever moves a WordPress here must use the terminal, although backup and restore of that same database work.
- Change: Give `BackupFromFile` a `part`. The file is read in an empty container of the same image (`compose::database(..).empty` is there already) and becomes a normal backup of that part. For the download, give out the parts as plain dumps in a tar (PostgreSQL custom format, SQL.gz, mongodump archive).
- Size: L (the download alone is M)
- Files: crates/actions/src/areas/backups/{import,download}.rs, crates/engine/src/backups/{import,inside,download}.rs, crates/integrations/src/databases/inside*, crates/api/src/routes/backups/{import,download}.rs, dashboard/src/areas/backups/{LoadFile,ServiceBackups,Copies}.tsx
- Test: a Compose project with `mariadb`: load a `mysqldump` file, restore it, read the rows; download it and load that file again.
- For everybody: no

### C47. Filters on the page with all deploys

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/issues/7596 , votes 6 (31 comments)
- Podnest today: "Deploys" lists all deploys of all projects, updated live (dashboard/src/areas/deploys/Deploys.tsx), but has no filter. `GET /deploys` only knows `service_id` (crates/api/src/routes/deploys/mod.rs:138-160).
- Change: Filter by project, server and state (running, failed), in the API and as choices above the table.
- Size: S to M
- Files: crates/api/src/routes/deploys/mod.rs, dashboard/src/areas/deploys/{Deploys.tsx,data.ts}, openapi.json
- Test: two projects, one failed deploy each; the filters for project and for "failed" return the right ones, also on page 2, and never one that the person may not see.
- For everybody: yes (only a page)

### C48. The page of an app says on which server it runs

- Kind: feature
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/discussions/6921 (2), https://github.com/coollabsio/coolify/discussions/6014 (1), https://github.com/coollabsio/coolify/discussions/5779 (1), https://github.com/coollabsio/coolify/discussions/6348 (1), votes about 5
- Podnest today: `Details` on the overview lists address, code, branch, environment and limits, but no server (dashboard/src/areas/projects/AppPage.tsx), nor does the project page or the map (its data holds the servers, but no part of dashboard/src/areas/map outside the fixtures shows them). Only a person who may move the app sees it under Settings, in the card for moving (dashboard/src/areas/servers/MoveServer.tsx, hidden without the right or without a second server). `server_id` is in the API answer already
- Change: A row "Server" with a link to its page, for apps, Compose projects and databases, only when there is more than one server the person may see.
- Size: S
- Files: dashboard/src/areas/projects/AppPage.tsx, the overviews in dashboard/src/areas/compose and databases
- Test: two servers: the name is shown and leads to /servers/<id>; one server: no row
- For everybody: no (nothing changes with one server)

### C49. Leave own visits and chosen paths out of the visitor numbers

- Kind: feature
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/discussions/12550 (3), https://github.com/coollabsio/coolify/discussions/12143 (1), https://github.com/coollabsio/coolify/discussions/12123 (1, title only), votes 5
- Podnest today: known bots, curl and uptime checkers are already left out of views and visitors (crates/engine/src/request_logs/line.rs:142 `is_program`). But nobody can name own addresses or paths: `save` counts every other view (request_logs/save.rs:62-90), and the setting is only on or off (PUT /services/{id}/request-logs). On a small site the owner's own visits are a large part.
- Change: two lists per app: paths such as `/admin/*`, and IP addresses. Caddy shortens addresses before it writes them, so an address must be matched in Caddy or as its /24.
- Size: M
- Files: crates/actions/src/areas/request_logs, crates/engine/src/request_logs/{save,caddy}.rs, dashboard/src/areas/visitors
- Test: with `/admin/*` in the list, a view of /admin/x adds to requests but not to views and visitors.
- For everybody: no

### C50. The commit in messages about a deploy

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/issues/5960, votes 0 (only worth it because it is tiny)
- Podnest today: a message names project, environment, number and branch or tag (crates/engine/src/deploy/alert.rs:71-76), not the commit. For an app from an image it does not say which image.
- Change: add the first 7 characters of `commit_sha`. For an image, its name and version from the source.
- Size: S
- Files: crates/engine/src/deploy/alert.rs
- Test: the message of a deploy from Git holds the short commit
- For everybody: yes
- Votes from https://github.com/coollabsio/coolify/discussions/5348 (2) and https://github.com/coollabsio/coolify/discussions/5966 (3). Same file as D126.

### C51. Scheduled jobs in containers without a shell

- Kind: feature
- Status: PROVEN missing (Podnest says it clearly)
- Coolify: https://github.com/coollabsio/coolify/issues/8244 , votes 4
- Podnest today: a job needs /bin/sh and env in the container, else "Commands need /bin/sh and env, and this container does not have them." (crates/engine/src/crons/place.rs:100-109). Starting, finding and stopping a run are shell scripts (place.rs:35-49). So an image such as SurrealDB or a distroless Go app can have no scheduled job.
- Change: A switch "run without a shell" that splits the command into words and starts it directly. The exit code then comes from Docker. Finding and stopping it after a restart needs another way than the script.
- Size: M to L
- Files: crates/engine/src/crons/{place,run}.rs, crates/actions/src/areas/crons/mod.rs, a migration, dashboard/src/areas/crons/CronForm.tsx
- Test: an image from `scratch` with one static program; the job runs, shows its output and code, and is stopped at its time limit.
- For everybody: no

### C52. Several servers behind one public address

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/discussions/7052 (2, 12 comments), https://github.com/coollabsio/coolify/discussions/6892 (2, the same with Cloudflare Tunnel), votes 4
- Podnest today: Each server's Caddy gets only the sites of its own apps (crates/engine/src/sites.rs `of(engine, server_id)`). At home or in an office the router sends ports 80 and 443 to one machine, so an app on a second machine is never reached. A tunnel is only possible on Podnest's own server (crates/engine/src/engine.rs `tls`: "Only this server can have a tunnel"). The sharing of visitors between copies (crates/engine/src/spread) already carries requests encrypted to other servers, but only for copies, and not for apps with volumes
- Change: A setting of a server "Its visitors come through this server": the first one's Caddy takes its names and certificates and passes requests on, the way `spread` does.
- Size: L. For after the beta
- Files: crates/engine/src/sites.rs, crates/engine/src/routes, crates/engine/src/spread, crates/engine/src/domains, crates/actions/src/areas/servers
- Test: an app with a volume on the second server answers at the first one's address, with the right visitor address in its log
- For everybody: no
- After the beta.

### C53. A message when a server waits for security updates or a restart

- Kind: feature
- Status: PROVEN (missing)
- Coolify: https://github.com/coollabsio/coolify/issues/6038 (4, people rely on these messages), https://github.com/coollabsio/coolify/issues/12882 (0, wants them correct after automatic updates). Votes 4
- Podnest today: the page Server safety shows waiting updates and "count only after a restart" (crates/engine/src/server_safety/report.sh:72, dashboard ServerSafety.tsx:482), but only after a person presses "Look": the only jobs are that button and the one that follows a change waiting to be kept (crates/engine/src/server_safety/mod.rs:169). No repeated look, no alert rule (rules are server.lost, disk.full, memory/cpu, certificates). With automatic security updates on, the saved list goes stale too, and a kernel update that needs a restart is never mentioned anywhere.
- Change: a switch per server, off by default: look once a day with fresh package lists, save the report, and send one alert when security updates have waited for some days or a restart is needed. On Podnest's own server each look starts a container with full rights, so it must be a person's choice.
- Size: M
- Files: crates/engine/src/server_safety/mod.rs, crates/actions/src/areas/server_safety/mod.rs, crates/engine/src/monitoring, dashboard/src/areas/server-safety
- Test: a report with a waiting security update opens one alert, a later one without it closes it; switched off, no look happens
- For everybody: no (off by default)

### C54. The certificate of an open database names the address people connect to

- Kind: feature
- Status: PROVEN for the name. LIKELY that clients built on rustls refuse the certificate fully, because it is an authority and the server's own certificate at once (not tried)
- Coolify: https://github.com/coollabsio/coolify/issues/2181, https://github.com/coollabsio/coolify/issues/5468, https://github.com/coollabsio/coolify/issues/11254, votes 3
- Podnest today: `make_certificate` (crates/actions/src/areas/databases/public.rs:180) puts only the service's slug into it, and marks it as a CA. The address shown is the server's address or the dashboard's domain (crates/api/src/routes/databases/mod.rs:220-222). So `sslmode=verify-full` fails, and so do programs that always compare the name once they get a CA, such as node-postgres. The docs offer only `verify-ca`.
- Change: make a small authority and a certificate signed by it, with the slug, the server's address and the dashboard's domain as names. Keep certificates that people have already downloaded until they ask for a new one.
- Size: M
- Files: crates/actions/src/areas/databases/public.rs, docs page access.md
- Test: `psql "sslmode=verify-full sslrootcert=…"` against the public address works, and a wrong name is refused.
- For everybody: no, only databases that are opened with TLS

### C55. Reach a server through another one (SSH jump host)

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/discussions/5495 (2, 11 comments), votes 2
- Podnest today: `dial` connects straight to host and port (crates/engine/src/servers/link.rs), and a server row has only host, port and user (crates/db/src/entities/servers.rs). A server in a private network can only be added if Podnest's own server is in that network
- Change: An optional "Connect through" that names another server already in Podnest and of the same team. `dial` opens a `direct-tcpip` channel there and speaks SSH over it, with the host key checked as now. Deleting the one in between is refused while it is used.
- Size: M
- Files: crates/engine/src/servers/link.rs, crates/actions/src/areas/servers, crates/db (one column), dashboard/src/areas/servers
- Test: in second_server.rs, a server that only the first one reaches is added and runs an app
- For everybody: no

### C56. Run a scheduled job as another user

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/discussions/5707 (2; it points to https://github.com/coollabsio/coolify/discussions/3152, not in my slice), votes 2
- Podnest today: `CronSpec` has no user (crates/actions/src/areas/crons/mod.rs), and `ContainerCommand` has only arguments and env (crates/core/src/container.rs:107), so a job runs as the image's user. Nextcloud's `cron.php` refuses root, and an image that runs as a plain user has no way to root. `su` works only from root, and only if the image has it
- Change: An optional user, with the same check as DockerOptions' `user`, given to Docker's exec. Starting as root in a container gives no right that the app's own `user` setting does not give.
- Size: S to M
- Files: crates/core/src/container.rs, crates/engine/src/host/local.rs, crates/engine/src/crons/place.rs, crates/actions/src/areas/crons/mod.rs, crates/db (one column), dashboard/src/areas/crons
- Test: a job `id -u` with user 33 prints 33, and the stop after the time limit still finds its processes
- For everybody: no

### C57. Messages to Matrix

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/discussions/6249 (2), votes 2
- Podnest today: 13 places in crates/integrations/src/notifications, none is Matrix. The general webhook cannot do it, because Matrix wants a token in a header and its own JSON
- Change: One new file there, with server, room and access token: `PUT /_matrix/client/v3/rooms/{room}/send/m.room.message/{id}`. Marked experimental like the others.
- Size: S
- Files: crates/integrations/src/notifications/matrix.rs, site docs notifications.md
- Test: against a stand-in, as for the others
- For everybody: no

### C58. A pasted `.env` keeps `${NAME}` as text

- Kind: bug
- Status: PROVEN that it stays text. Whether that is a bug or a missing feature is a matter of view; no docs page says that it is not filled in
- Coolify: https://github.com/coollabsio/coolify/issues/2316 (3), /issues/6253 (2), /issues/1967 (1): 6 votes
- Podnest today: `readEnvFile` (dashboard/src/areas/projects/env-file.ts:4-37) does not look at `$`, and `current_env` (crates/actions/src/areas/deploys/mod.rs:650-700) hands values on as they are. Input `APP_NAME=Shop` and `MAIL_FROM_NAME="${APP_NAME}"`, or `DATABASE_URL=postgres://${DB_USER}:${DB_PASSWORD}@db/shop`: the app gets the text with `${...}`. Only the importer from Coolify fills names in (crates/api/src/routes/imports/coolify/env.rs). Compose files do fill in, but from values that themselves stay text.
- Change: small: when pasting, fill in `${NAME}` from names in the same paste (not in single quotes, not after `\$`), and say which names were not found. Do not do it at deploy time without a switch: passwords with `$` must stay as they are.
- Size: S
- Files: dashboard/src/areas/projects/env-file.ts, env-file.test.ts, EnvVars.tsx, NewApp.tsx
- Test: env-file.test.ts with both inputs, single quotes, `\$`, and names in a circle
- For everybody: yes, but only for what is pasted from then on
- Do it with D49 and D69.

### C59. Trust a company's own certificate authority

- Kind: feature (half of it is built and cannot be switched on)
- Status: PROVEN that an installed Podnest has no way to set it. LIKELY that setting it is enough for `reqwest` (its source was not on this machine; rustls-native-certs is documented to read SSL_CERT_FILE)
- Coolify: https://github.com/coollabsio/coolify/issues/9762 (S3 store, 1), https://github.com/coollabsio/coolify/issues/12249 (Vault, 0), https://github.com/coollabsio/coolify/issues/5725 (GitLab LFS, 0), https://github.com/coollabsio/coolify/issues/12648 (image scan, 0). Votes 1
- Podnest today: the first team may use hosts in a private network (crates/integrations/src/network.rs, `Place::Private`), and those often have a certificate of an own authority. `engine` is already written for it: "Companies with their own certificates set `SSL_CERT_FILE` for `engine`" (crates/engine/src/build/buildkit.rs:607-617), and Git keeps that variable (crates/engine/src/build/source.rs:868). But install/server/compose.yml passes only named variables to `web` and `engine`, without SSL_CERT_FILE, and mounts no certificate. It is "replaced by every update: do not edit it" (podnest-admin:255 copies it again), and podnest-admin:100 names the file with `-f`, so a compose.override.yml is not read. Nothing in install/, docs/ or the site's docs tells how. Self-hosted GitLab, Gitea, Vault, S3, OIDC and mail servers with such a certificate therefore fail on HTTPS.
- Change: a command such as `podnest-admin trust /path/ca.pem` (or a folder /opt/podnest/certificates) that joins the system's authorities and the own one into one file, mounted read-only in `web` and `engine` with SSL_CERT_FILE set. It must be the joined list, because SSL_CERT_FILE replaces the usual one. Plus one docs page. Without an own certificate nothing changes.
- Size: M
- Files: install/server/compose.yml, install/server/podnest-admin, install/tests/on-server.sh, site/src/content/docs/get-started/install.md
- Test: an HTTPS stand-in signed by an own authority. Vault's `read` fails before the command and works after it, a public address still works, and both survive an update.
- For everybody: no
- Wider than D109, which is only for backup places.

### C60. Backups without a stop for Immich, Supabase and others with their own database image

- Kind: feature
- Status: PROVEN that it is missing (on purpose so far: a test lists `supabase/postgres` as not known)
- Coolify: https://github.com/coollabsio/coolify/issues/1875 (0), https://github.com/coollabsio/coolify/issues/2977 (0), https://github.com/coollabsio/coolify/issues/3681 (1), https://github.com/coollabsio/coolify/issues/12244 (0, grants must survive). Votes: 1
- Podnest today: only official images, `pgvector/pgvector` and `postgis/postgis` count as a database inside a project (crates/integrations/src/databases/inside.rs:30-62). In our own catalog these are left out: supabase, kortix (`supabase/postgres`), immich (`ghcr.io/immich-app/postgres`), timescaledb, mcpspan (`timescale/timescaledb`), bookstack, booklore (`lscr.io/linuxserver/mariadb`), mixpost (`mysql/mysql-server`), heyform (`percona/percona-server-mongodb`). They can still be backed up, but only by stopping the whole service while all its volumes are copied. For Immich that is every photo.
- Change: Add the images one by one, each only after the full copy/restore test passes. Start with immich and linuxserver/mariadb. Supabase (its administrator is not `postgres`) and TimescaleDB (needs its own steps before and after a restore) need more than a line.
- Size: S for the easy ones, M with Supabase and TimescaleDB
- Files: crates/integrations/src/databases/inside.rs (and inside/postgres.sh for the harder ones)
- Test: the existing `postgres(image)` and `mysql(kind, image)` tests in inside.rs with each new image.
- For everybody: no

### C61. A link from a deploy to its commit

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/issues/11482, https://github.com/coollabsio/coolify/issues/9186, https://github.com/coollabsio/coolify/issues/2589, votes 1
- Podnest today: `Commit` (dashboard/src/areas/deploys/parts.tsx:52) shows 7 characters as plain text, and so does the Previews tab (AppPreviews.tsx, `Row`). No address of a commit is anywhere in dashboard/src.
- Change: Link it to the commit at GitHub, GitLab, Gitea, Forgejo, Bitbucket or Azure DevOps. The server should make the address, because it knows the host of a connection. No link for a plain Git address.
- Size: S
- Files: crates/api/src/routes/ (deploys), dashboard/src/areas/deploys/parts.tsx, dashboard/src/areas/previews/AppPreviews.tsx
- Test: a deploy of `acme/shop` from GitHub has `https://github.com/acme/shop/commit/<sha>`; one from a deploy key has none.
- For everybody: yes (only how it looks)

### C62. Stop a running build when a newer push arrives

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/issues/168 , votes 0
- Podnest today: a new deploy cancels only older ones that still wait (crates/actions/src/areas/deploys/mod.rs:230-256). One that builds runs to its end and goes live first, so with a 10 minute build the newest commit waits up to 10 minutes.
- Change: A switch for each app, off by default, that also cancels an older deploy while it is in the state building, the way `CancelDeploy` does. Never later than that, because the command before going live may run.
- Size: S
- Files: crates/actions/src/areas/deploys/mod.rs, services/settings.rs, dashboard app settings
- Test: with the switch on, a second push during a build cancels the first and builds at once; during "starting" it does not.
- For everybody: no

### C63. An app may take longer than 60 seconds to end

- Kind: feature
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/discussions/12844, votes 1 (a second person there has jobs of 15 minutes)
- Podnest today: `stop_seconds` of an app is 1 to 60 (crates/actions/src/areas/services/docker.rs:15 LONGEST_STOP, :106). The reason given: "The queue of the app waits for it at each new version." Compose files may ask for 600 (compose/file.rs:726; that it is not used is a find of others). A queue worker in the middle of a 5-minute job is killed.
- Change: allow up to 1 hour for an app, and let the old version end in a job outside the group of the app, so the next deploy does not wait for it.
- Size: M
- Files: crates/actions/src/areas/services/docker.rs, crates/engine/src/deploy/sleep.rs, switch.rs, dashboard/src/areas/projects/DockerSettings.tsx
- Test: an app with `stop_seconds: 90` whose trap sleeps 70 s and writes a file. Deploy twice in a row: the second goes live without waiting, and the file is there.
- For everybody: no
- Same code as D6.

### C64. An app knows on which server it runs

- Kind: feature
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/issues/7738, votes 1 (37 comments)
- Podnest today: An app gets PODNEST_URL, PODNEST_COMMIT and PODNEST_BRANCH (crates/engine/src/deploy/facts.rs:18-22), and previews PODNEST_PULL_REQUEST. Nothing names the server. All copies of an app on several servers get the same env vars, so their logs and error reports cannot say where something went wrong.
- Change: Add PODNEST_SERVER with the name of the server when a container starts there (not at build time). A value of the person goes first, as with the others.
- Size: S
- Files: crates/engine/src/deploy/{facts,mod}.rs, crates/engine/src/spread/mod.rs, site/src/content/docs/apps/env-vars.md
- Test: an app on two servers: each copy sees the name of its own server; an own env var with that name stays
- For everybody: yes (one more env var in every new container)

### C65. An app in a monorepo folder can use the shared packages next to it

- Kind: feature (close to a bug: the docs send people there)
- Status: PROVEN that only the app's folder reaches the build, by reading. That `workspace:` packages then fail to install follows from it, not run
- Coolify: https://github.com/coollabsio/coolify/discussions/5656 (Vercel's "include files outside the root directory"), votes 0 to 1
- Podnest today: Input: a repository with `pnpm-lock.yaml`, `packages/ui` and `apps/web`, and "Folder of the app" `apps/web`, as the hint and site/src/content/docs/apps/builds.md:40 say. `Builder::build` takes that folder as `root` (crates/engine/src/build/mod.rs:220), and Railpack, Nixpacks, buildpacks and Dockerfiles get only it (`context: root` in build/dockerfile.rs, build/railpack.rs `run_apart(.., root, ..)`). The lock file and `packages/ui` are missing, so the install fails, and nothing says why. A way round exists but is not in the docs: leave the folder empty and set own build and start commands, or a Dockerfile path such as `apps/web/Dockerfile`. On Vercel the files outside are included by default. Checked: no option, test or docs about workspaces
- Change: Smallest step: explain the way round in builds.md and under the field, and add a line to the log when the folder has a `package.json` but the lock file or a workspace file is only above it. Full step: a switch "The build needs files outside this folder", which sends the whole repository and runs the commands in the app's folder.
- Size: S for the hint, L for the switch
- Files: crates/engine/src/build/{mod,railpack,dockerfile}.rs, dashboard/src/areas/projects/AppFields.tsx, site/src/content/docs/apps/builds.md
- Test: a repository with a workspace package: the log names the cause; with the switch, `apps/web` imports `packages/ui` and answers
- For everybody: the hint yes, the switch no

### C66. Delete an account

- Kind: feature
- Status: PROVEN that it is missing for accounts that SCIM does not manage
- Coolify: https://github.com/coollabsio/coolify/issues/8172 (1), /issues/1935 (0), /issues/266 (0): 1 vote
- Podnest today: removing somebody takes their roles, keys and open invites (crates/actions/src/areas/teams/members.rs, `RemoveMember`), but the account with name, email and password stays, and they can still sign in, to nothing. The only code that deletes a user is for SCIM (crates/actions/src/areas/scim/people.rs:326). `podnest-admin` has no command for it (crates/server/src/admin/mod.rs).
- Change: "Delete my account" for oneself, refused for the last Owner of a team; and for an Owner of the first team, deleting accounts that are in no team.
- Size: M
- Files: crates/actions/src/areas/account/mod.rs, crates/api/src/routes/auth/account/, dashboard account/
- Test: the last Owner is refused; afterwards the email can be invited again and old sessions answer 401; the audit log stays readable
- For everybody: no
- Needs a safety review.

### C67. Say that folders of the server are not in a backup

- Kind: feature
- Status: PROVEN
- Coolify: its storage backups include such folders, see https://github.com/coollabsio/coolify/issues/12682 (0) and https://github.com/coollabsio/coolify/issues/13054 (0). Votes: 0
- Podnest today: `volumes_of` takes only `VolumeKind::Volume` (crates/actions/src/areas/backups/mod.rs, `volumes_of`), so a folder such as `/mnt/data:/var/lib/app` of an app or Compose project is never copied. If the service also has a volume, the backup is green and nobody is told: `warnings_of` (mod.rs:276-284) knows only local place, recovery file and stop, and neither adding a folder (crates/actions/src/areas/volumes/folder.rs:182) nor the docs on backups mention it. Relative folders (`./data`) are fine: they are in the project's own volume.
- Change: One more warning when a plan or backup is made for something with server folders, naming them: "These folders of the server are not in the backup: ...". Copying them too can come later.
- Size: S
- Files: crates/actions/src/areas/backups/mod.rs, plans.rs, make.rs, one line in site/src/content/docs/databases/backups.md
- Test: an app with a volume and a folder: the preview of `backups.plans.create` holds the folder's path.
- For everybody: yes (a text only)

### C68. New people join through the company login without an invite

- Kind: feature
- Status: PROVEN that it is missing
- Coolify: https://github.com/coollabsio/coolify/issues/8042 (0 votes, 57 comments), /issues/12990 (0): 0 votes
- Podnest today: a person whom nobody invited gets `Problem::Unknown`, "No person of this team and no invite fits" (crates/api/src/routes/auth/sso/sign_in.rs, `enum Problem`). SCIM can make people before, but not every provider has it. No setting for a role for new people was found.
- Change: for a company login, off by default: "People who sign in here for the first time join with this role". Only with a checked email of a domain the team has proven, and never as Owner. Needs a safety review.
- Size: M
- Files: crates/actions/src/areas/sso/mod.rs, crates/api/src/routes/auth/sso/sign_in.rs, dashboard teams/CompanyLogin.tsx
- Test: off: `unknown`; on: joins with the role; an unchecked email, another domain and an existing account do not
- For everybody: no
- Needs a safety review.

### C69. The command before going live may take longer than an hour

- Kind: feature
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/issues/6935 , votes 0 (7 comments)
- Podnest today: fixed at 60 minutes, then it is stopped and the deploy fails (crates/engine/src/deploy/before.rs:36, :203). Scheduled jobs and single commands can choose up to 1440 minutes (crates/actions/src/areas/crons/mod.rs:117, commands/mod.rs:91). A migration of a big table is cut off in the middle.
- Change: A limit in minutes next to the command, 60 by default, up to 1440.
- Size: S
- Files: crates/engine/src/deploy/before.rs, crates/actions/src/areas/services/settings.rs, dashboard app settings
- Test: limit of 1 minute with `sleep 90` fails and names the limit; 2 minutes passes.
- For everybody: no

### C70. "Only if one of these changed" in the dashboard for Compose projects

- Kind: feature (tiny)
- Status: PROVEN missing in the dashboard, there in the API
- Coolify: https://github.com/coollabsio/coolify/issues/6560 (0 votes, 6 comments)
- Podnest today: `SourceSpec.watch_paths` works for every service from Git (crates/actions/src/areas/services/source.rs:36, crates/engine/src/git/mod.rs:189-192), and an import from Coolify fills it in. The field is only in dashboard/src/areas/projects/AppFields.tsx:396. A project's form has only `repo`, `branch`, `root_dir` and `path` (dashboard/src/areas/compose/Repository.tsx:11). `tag_pattern` is missing there too.
- Change: Show both fields in the settings of a project from Git.
- Size: S
- Files: dashboard/src/areas/compose/Repository.tsx, Settings.tsx, form.ts
- Test: form.test.ts: a changed list is in the request, and saving something else keeps it.
- For everybody: no

### C71. Change the SSH key of a server

- Kind: feature
- Status: PROVEN
- Coolify: https://github.com/coollabsio/coolify/issues/12937, votes 0 (4 comments)
- Podnest today: A server's key is set once, in `AddServer`. `UpdateServer` has name, host, port, username, roles and builds_at_once, but no key (crates/actions/src/areas/servers/mod.rs:178), and neither the API routes (crates/api/src/routes/servers/mod.rs) nor the dashboard have another way. `trust_new_key` is about the server's own key, not ours. If a pasted key leaks, the only way is to remove the server and add it again, and `DeleteServer` refuses that while any service is on it, counting the bin. So every app has to move first.
- Change: An action "new key": Podnest makes a new pair (or takes a pasted one), adds its public key over the old connection, signs in with it, saves it, and then takes the old line out of `authorized_keys`. Never the other way round, or it locks itself out. If the old key was pasted, ask before removing it, because other programs may use it.
- Size: M
- Files: crates/actions/src/areas/servers/{mod,credentials}.rs, crates/engine/src/servers/, crates/api/src/routes/servers/mod.rs, dashboard/src/areas/servers/ServerSettings.tsx
- Test: with the SSH server of crates/engine/tests/servers.rs: after the change the new key signs in, the old one does not, other lines of the file are the same; if the new key does not work, the old one stays
- For everybody: no
- Needs a safety review.

### C72. `[no ci]` and `[skip cd]` also skip a deploy

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/issues/8093, https://github.com/coollabsio/coolify/issues/10870, votes 0
- Podnest today: `SKIP` (crates/engine/src/build/source.rs:283) knows `[skip ci]`, `[ci skip]` and `[skip deploy]`. GitHub also takes `[no ci]`, `[skip actions]` and `[actions skip]`, and Coolify `[skip cd]`. A commit with one of those is deployed.
- Change: Add `[no ci]` and `[skip cd]`. Leave out the two with "actions", because they speak only of GitHub Actions. One line and the docs.
- Size: S (tiny)
- Files: crates/engine/src/build/source.rs, site/src/content/docs/apps/auto-deploy.md
- Test: the test in crates/engine/tests/git.rs with `[no ci]`.
- For everybody: yes

### C73. Websites on only one IP address of the server

- Kind: feature
- Status: PROVEN missing
- Coolify: https://github.com/coollabsio/coolify/issues/7720, votes 0 (few people; only worth it because it is small)
- Podnest today: Caddy always takes the ports 80 and 443 of all addresses: `ports: ["80:80", "443:443", "443:443/udp"]` in `install/server/compose.yml:93`, which every update replaces, and the same in `crates/engine/src/servers/set_up.rs:56`. The installer stops if any address already uses them (`install/install.sh`, `check_ports`). So a server with two addresses cannot keep another web server on the second one.
- Change: An optional `PODNEST_BIND` in `.env`, put in front of the three ports, and the installer then looks only at that address. Podnest's own server first.
- Size: S
- Files: install/server/compose.yml, install/install.sh
- Test: a played server with two addresses and nginx on one: the install works, and both answer
- For everybody: no (empty means as today)
