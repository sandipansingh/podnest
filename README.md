<p align="center">
  <br />
  <a href="https://podnest.dev">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="dashboard/design/logo/logo-white.svg" />
      <img src="dashboard/design/logo/logo-black.svg" alt="Podnest" width="260" />
    </picture>
  </a>
</p>

<h3 align="center">Deploy your apps to your own server.</h3>

<p align="center">
  Push to Git, and Podnest builds the app, gives it HTTPS and puts it live.<br />
  Free and open source, with no paid edition.
</p>

<p align="center">
  <a href="https://podnest.dev">Website</a> ·
  <a href="https://podnest.dev/docs/">Docs</a> ·
  <a href="https://podnest.dev/docs/get-started/install/">Install</a> ·
  <a href="https://podnest.dev/docs/features/">All features</a> ·
  <a href="docs/roadmap.md">Roadmap</a>
</p>

![A project in Podnest: four apps and two databases on a map, with the lines between them and the latest deploys](docs/images/project.webp)

> [!WARNING]
> **Podnest is an early preview.** Try it on a fresh server, and keep nothing important on it yet.
> The public beta is planned for 4 January 2027.

## Install

You need a fresh server with Ubuntu 22.04, Ubuntu 24.04 or Debian 12, at least 1 GB of memory, and
ports 80 and 443 open, with an Intel, AMD or ARM processor. So far the line was tried on Ubuntu, not
yet on Debian. Run this on the server:

```sh
curl -fsSL https://podnest.dev/install.sh | sh
```

It asks no questions, and you don't need a domain to try it. At the end it shows a link. Open it,
create your account, and [deploy your first app](https://podnest.dev/docs/get-started/first-app/).

You can read [the script](install/install.sh) first. The
[install guide](https://podnest.dev/docs/get-started/install/) shows how to use your own domain, and
there are guides for [updating](https://podnest.dev/docs/operate/update/) and
[uninstalling](https://podnest.dev/docs/operate/uninstall/).

## Why Podnest

- **Everything is free.** Company login, custom roles and the full audit log are included. There is
  no license key, and Podnest sends no usage data to us.
- **Mistakes can be taken back.** Return to an earlier version in one click, undo most settings
  changes, and find deleted projects in a bin for 7 days.
- **Backups are tested.** Podnest restores each database backup to check it, and tells you which one
  would not have helped you.
- **AI asks first.** Claude, Cursor and other AI apps can work with your server. Risky changes wait
  until a person says yes.
- **It fits a small server.** Podnest's own parts used about 140 MB of memory together in our
  measurement, not counting Docker.

## A look inside

<table>
  <tr>
    <td width="50%"><img src="docs/images/app.webp" alt="An app with its live version and the versions before it" /><br /><b>Apps.</b> The live version, and the ones you can go back to.</td>
    <td width="50%"><img src="docs/images/deploy.webp" alt="One deploy with its build log" /><br /><b>Deploys.</b> Each one keeps its log, which you can search.</td>
  </tr>
  <tr>
    <td><img src="docs/images/backups.webp" alt="A list of backups, most of them marked Check passed" /><br /><b>Backups.</b> Each one shows if its test restore worked.</td>
    <td><img src="docs/images/domains.webp" alt="A list of domains with their certificates and states" /><br /><b>Domains.</b> Every address, and what is left to do for it.</td>
  </tr>
</table>

<p align="center"><sub>The dashboard, with example data.</sub></p>

## What it can do

Every feature on this page is still **experimental**: it passes its automatic tests, but most were
not yet tried with real accounts and servers.

| Part | What you get |
|---|---|
| **[Deploys](https://podnest.dev/docs/apps/applications/)** | From GitHub, GitLab, Bitbucket, Gitea, Forgejo, Azure DevOps or any Git address, from a Docker image, or from a folder. Builds common frameworks without a Dockerfile |
| **[Previews](https://podnest.dev/docs/apps/previews/)** | A separate copy of the app for every pull request or branch |
| **[Databases](https://podnest.dev/docs/databases/)** | PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse, libSQL and SQLite |
| **[Backups](https://podnest.dev/docs/databases/backups/)** | Encrypted and on a schedule, to S3 storage, SFTP or WebDAV |
| **[One-click services](https://podnest.dev/templates/)** | 782 ready apps that passed a start test, from the lists of Dokploy and Coolify |
| **[Docker Compose](https://podnest.dev/docs/compose/)** | Projects from Git or pasted in, and export back to plain Compose files |
| **[Domains](https://podnest.dev/docs/domains/own-domain/)** | HTTPS that renews itself, redirects, passwords, IP rules, and a login page in front of any app |
| **[Servers](https://podnest.dev/docs/servers/add-a-server/)** | Several servers over SSH, usage graphs, alerts, and firewall settings |
| **[Teams](https://podnest.dev/docs/teams/members-and-roles/)** | Passkeys, two-factor codes, custom roles, and [company login](https://podnest.dev/docs/teams/company-login/) with OIDC, SAML and SCIM |
| **[Tools](https://podnest.dev/docs/tools/cli/)** | Command line, [API](https://podnest.dev/docs/tools/api/), [TypeScript SDK](https://podnest.dev/docs/tools/sdk/), [Terraform](https://podnest.dev/docs/tools/terraform/), and an [MCP server](https://podnest.dev/docs/tools/mcp/) for AI apps |

**Planned, not working yet:** Docker Swarm, a separate build server, wildcard addresses through
Cloudflare, and masked database copies for previews.

The [feature list](https://podnest.dev/docs/features/) shows the state of every single feature.

**Already using something else?** You can bring your projects over from
[Dokploy](https://podnest.dev/docs/guides/from-dokploy/) or
[Coolify](https://podnest.dev/docs/guides/from-coolify/).

## How it works

Podnest is written in Rust, and its dashboard in React. It has two main parts. `web` shows the
dashboard and faces the internet, so it never gets access to Docker. `engine` builds and runs your
apps, and nobody can reach it from outside. Caddy handles HTTPS and sends visitors to the right app.
Podnest keeps its own data in SQLite, or in PostgreSQL if you prefer.

[Architecture](docs/architecture.md) has the diagrams, and [Design](docs/design.md) explains
deploys, rollback, restarts and security.

## Help build it

You need Rust, Node.js and Docker.

```sh
git clone https://github.com/sandipansingh/podnest.git
cd podnest
make setup   # once
make dev     # opens at http://localhost:5173
make check   # all checks, before a pull request
```

- [Status](docs/status.md) says what works and what comes next.
- [Issues](https://github.com/sandipansingh/podnest/issues) are the place for bugs and questions.
- The features for the beta are fixed. New ideas are collected in [later.md](docs/later.md).

Found a security problem? Please report it in private, as [SECURITY.md](SECURITY.md) says.

## License

[Apache 2.0](LICENSE). Podnest reuses some code and templates from Coolify and Dokploy, with thanks.
[THIRD_PARTY.md](THIRD_PARTY.md) lists each source and its license.
