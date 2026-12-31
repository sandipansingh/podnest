# Third-party code

Anything copied or adapted from another project is listed here, in the same pull request that adds
it. Ordinary dependencies in `Cargo.toml` and `package.json` do not need a row.

| Our file or folder | Source | Commit | License | Changed? |
|---|---|---|---|---|
| `templates/catalog` (from Dokploy), `templates/licenses/dokploy-templates-MIT.txt` | [Dokploy/templates](https://github.com/Dokploy/templates), `blueprints/` | `9e71cec2cc25d4144104d494992edcd5c63852b3` | MIT | Yes, converted |
| `templates/catalog` (from Coolify), `templates/licenses/coolify-Apache-2.0.txt` | [coollabsio/coolify](https://github.com/coollabsio/coolify), `templates/compose/` | `077debbb7ba728a12332f3243424d8cc425e1121` | Apache 2.0 | Yes, converted |
| `crates/api/src/routes/imports/dokploy` | [Dokploy/dokploy](https://github.com/Dokploy/dokploy), `packages/server/src/services/project-export-import` and the env vars in `packages/server/src/utils/docker/utils.ts` | `9c7844a2811acd24cc7dfd0bf06fb148bfb28e8f` | Apache 2.0 | Yes, the file format and the rules for env vars, rewritten in Rust |
| `crates/api/src/routes/imports/coolify` | [coollabsio/coolify](https://github.com/coollabsio/coolify), `app/Http/Controllers/Api`, the models in `app/Models`, and the rules for env vars in `bootstrap/helpers/docker.php` | `077debbb7ba728a12332f3243424d8cc425e1121` | Apache 2.0 | Yes, the answers of the API and the rules for env vars, rewritten in Rust |
| `dashboard/public/licenses` | License files of the fonts [Inter Tight](https://github.com/rsms/inter-tight) and [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono), which the dashboard ships | Fontsource 6.0.2 | OFL 1.1 | No |
| `site/public/licenses`, and the drawings that the website builds in | License files of the fonts [Inter Tight](https://github.com/rsms/inter-tight) and [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono); marks from [Simple Icons](https://github.com/simple-icons/simple-icons); icons from [Lucide](https://github.com/lucide-icons/lucide) | Fontsource 6.0.2, Simple Icons 16.42.0, Lucide 1.98.0 | OFL 1.1 (fonts), CC0 1.0 (Simple Icons), ISC (Lucide) | No |

Allowed: Coolify (Apache 2.0), Dokploy outside its `/proprietary` folders (Apache 2.0), Dokploy's
templates repo (MIT). Keep copyright notices, and say in the file when it was changed.

**Never open or copy anything in a Dokploy `/proprietary` folder.** Its license does not allow use
in production without a paid agreement.
