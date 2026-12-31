# Podnest

Deploy your apps to your own server. Push to Git, and Podnest builds the app, gives it HTTPS, and
switches to the new version without dropping a request.

**Status: being built.** There is no release to install yet. A public beta is planned for 4 January
2027. Until then, do not use it for anything important.

![How the parts of Podnest fit together](docs/diagrams/1-the-parts.jpg)

## What will make it different

- **Everything is free.** Company login (SAML), SCIM, custom roles and the full audit log included.
  No license key, no telemetry.
- **Runs on small servers.** Written in Rust. The target is under 150 MB for Podnest itself.
- **Undo anything.** Settings, deleted projects, service updates and bad deploys.
- **AI access with a human in control.** An AI prepares a plan, and a person approves it.

## Start here

| Read | For |
|---|---|
| [Architecture](docs/architecture.md) | Diagrams of how it all fits together |
| [Roadmap](docs/roadmap.md) | Every feature, the stages and the dates |
| [Design](docs/design.md) | How deploys, rollback, restarts and security work |
| [Decisions](docs/decisions.md) | What was asked, what was decided, and why |
| [Data model](docs/data-model.md) and [API](docs/api.md) | The shared base every area builds on |
| [Areas](docs/areas.md) | Who builds what, and in which folder |
| [Foundation plan](docs/plans/foundation.md) | The first thing to build |
| [Project kit](docs/project-kit.md) | Text to paste into the Claude Code project |

## Security

Found a security problem? Please report it in private, as [SECURITY.md](SECURITY.md) says.

## License

[Apache 2.0](LICENSE). Code reused from other projects is listed in [THIRD_PARTY.md](THIRD_PARTY.md).
