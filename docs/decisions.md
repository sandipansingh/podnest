# What we decided, step by step

Every question raised while planning Podnest, what came out of it, and why. Newest decisions win
where two disagree. If a decision changes, add a new row and mark the old one as replaced.

Planned between 27 and 31 December 2026.

## The product

| # | What was asked | What we decided | Why |
|---|---|---|---|
| 1 | Make an open source platform like Dokploy, Coolify and Vercel | A self-hosted deployment platform in Rust, built on Docker | Kubernetes is too heavy for cheap servers. A fork would be someone else's product with a new name |
| 2 | Give for free what others sell under a license | No paid features, no license key, no telemetry. Apache 2.0 for the whole repo | This is the main promise. Company login with SAML, SCIM and custom roles are free here |
| 3 | Every Dokploy feature, every Coolify feature, "and more" | All of it is in the beta, sorted into stages 1 to 5 | Both projects' docs were compared twice, and the gaps were added to the [roadmap](roadmap.md) |
| 4 | It must stand out and be better | Ten must-haves at launch, listed in the roadmap | Services, MCP and CLI were named by the owner. The others were not found in the Dokploy or Coolify docs we searched, or cost money there |
| 5 | Can code alone match Vercel? | No worldwide network, no SOC 2 certificate, no hosted version | They need servers in many countries, auditors, or a business |
| 6 | What if a feature is not ready? | Switch it off and list it as planned | Nothing is faked to fill the list |

## The architecture

| # | What was asked | What we decided | Why |
|---|---|---|---|
| 7 | Which language? | Rust for the server, TypeScript and React for the dashboard | Rust used 3 MB idle in our test, Next.js 120 MB. The dashboard runs in the browser, so it costs the server nothing |
| 8 | Light enough for an old VPS, without losing features | Same features on every server. Only the defaults follow its size | Parts that are switched off use no memory. Small servers can build on GitHub |
| 9 | Is SQLite really good enough? | First: SQLite only. **Replaced by 10** | It was fast enough in tests, but large installs were a fair worry |
| 10 | No compromise on the architecture | SQLite by default, PostgreSQL as a choice, one command to move | Both handled far more than Podnest needs. Grafana and Gitea advise against SQLite for large installs |
| 11 | Why no Redis? Dokploy and Coolify use more parts | No Redis inside Podnest. Users can still run it for their apps | Hot data stays in memory, jobs in the database, live logs stream directly, Caddy balances load |
| 12 | What do we use where Dokploy uses Traefik? | Caddy only | HTTPS by default, safe route changes, and nothing facing the internet needs Docker |
| 13 | Is it safe? | Two parts: `web` faces the internet and never gets Docker, `engine` has Docker and is not reachable | A break-in at `web` does not hand over the server |
| 14 | How are apps built? | Railpack or a Dockerfile, with static sites, buildpacks and Nixpacks as options | Railpack replaces Nixpacks. Nixpacks stays for people moving over |

## How it behaves

| # | What was asked | What we decided | Why |
|---|---|---|---|
| 15 | What if the server restarts? | Sites come back first, without Podnest. Interrupted builds run again, waiting deploys survive. 16 cases are listed in the [design](design.md) | In our test the site answered 1.4 seconds after Docker started. Dokploy and Coolify cancel or fail that work |
| 16 | How does rollback work? | Any of the last 10 versions (or as many as you choose) in seconds, with that version's settings. New pushes wait until Resume | Otherwise the next push could bring the bug back |
| 17 | What about the database on rollback? | Save it before a deploy changes it. Offer code only, or code and database. Never move it back automatically | Moving it back deletes new orders or signups |
| 18 | AI access (MCP) | The AI prepares a plan, a person approves it, and it can be undone. The server enforces this | In Coolify the AI app confirms its own dangerous actions |
| 19 | One-click services | About 900 templates converted, each one started and checked before it is listed | A long list of broken templates helps nobody |

## Working together

| # | What was asked | What we decided | Why |
|---|---|---|---|
| 20 | Copy nothing from Dokploy or Coolify | **Replaced by 21** | |
| 21 | The owner lifted that rule | Reuse with credit, where the license allows. Never open Dokploy's `/proprietary` folders | Coolify is Apache 2.0. Dokploy is Apache 2.0 outside those folders. Using them in production needs a paid agreement |
| 22 | Why only 6 threads and not 30? | **Replaced by 25** | |
| 23 | When is it due? | Public beta on 4 January, 5 January is spare. Features stop on Sunday evening, 3 January | The owner's Claude plan runs to 5 January |
| 24 | What is it called? | **Podnest** | Short and easy to say. `podnest.dev` looked free, and no software with that exact name was found. `.com` is owned by someone else and for sale. GitHub names and trademarks were not checked |
| 25 | No limit on threads, finish as fast as possible | Every job starts when the part it needs is merged. About 100 threads in all, merged in three lanes | What makes a job wait is missing code, not a number. The owner has enough usage |
| 26 | How do we test that many pull requests? | A quick check on each, all tests on each batch | GitHub's free plan includes about 2,000 test minutes a month for private repositories |
| 27 | Which logo and colors? | The **Dock** logo in black and white, dark theme only. Files are in `dashboard/design` | Picked by the owner on 31 December, after turning down a first round. Color is left for status only |

## Still open

| Question | Who | By |
|---|---|---|
| Buy `podnest.dev` | Owner | Before launch |
| A Linux server (4 GB is best) and a domain on Cloudflare DNS | Owner | 2 January |
| Make the repo public | Owner | 4 January |

## Numbers we measured

Tests from 27 to 30 December on one machine. They compare options and do not promise speed.

| Test | Result |
|---|---|
| SQLite, 1 million rows, one CPU, 2 writers and 4 readers | 870 safe writes and 7,100 page reads per second, 0 errors |
| PostgreSQL 17, same load | 1,790 safe writes and 4,270 page reads per second, 0 errors |
| SQLite killed hard in the middle of writing | 10 of 10 passed the integrity check |
| Idle memory | Rust with SQLite 3 MB, Caddy 11 MB, Traefik 20 MB, Redis 6 MB, PostgreSQL 37 to 50 MB, Next.js 120 MB |
| Building an empty Next.js app | Peaked at 487 MB |
| Docker and every container killed | Site back 1.4 seconds after Docker started |
