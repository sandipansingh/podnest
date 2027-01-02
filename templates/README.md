# One-click services

About 950 services, converted from two open collections into files that plain Docker Compose can run.

| Folder | Holds | Written by |
|---|---|---|
| `catalog/<slug>/` | `template.json` and `compose.yaml` | The converter. Do not edit by hand |
| `fixes/<slug>.json` | What we change in one template | People |
| `checks/<slug>.json` | The last start test of one template | `check` |
| `report.json` | Counts, and every template left out with its reason | The converter |
| `converter/` | The converter and the start test | People |

A template is **not** ready to list just because it is in `catalog/`. List it only when
`checks/<slug>.json` says `"ok": true` for the same version. Do not show the others
in the beta's list: that covers the ones that fail, the ones not tested yet, and the ones that need
control over the server, which `check` never starts.

## Commands

Needs Node 22.18 or newer, and Docker.

```
cd templates/converter
npm ci
npm test

# Convert again, from checkouts of github.com/Dokploy/templates and github.com/coollabsio/coolify
npm run convert -- --dokploy <folder> --coolify <folder>

# Start-test templates
npm run check -- n8n ghost
npm run check -- --letters a-c --prune-images
```

`check` starts the template, asks each web port for a page, looks again 15 seconds later, and then
removes the containers and their data. It does not run a template that asks for power over the
server (see `needs`). `--timeout` changes the 300 seconds it waits. `--prune-images` deletes unused
images after each template, **all of them on this machine**, to save disk.

Each service gets 1024 MB in the test, as in Podnest, unless its Compose file sets a limit. `--memory`
changes that number. The result holds `memory_mb`, the most that each service used. Podnest shows the
sum before an install. `out_of_memory` names the services that hit their limit. If one does, or comes
close to it, set `mem_limit` in its fix to about twice what it uses with `--memory 6144`.

## Testing and fixing

[TESTING.md](TESTING.md) says how to test a template and record the result.

A fix can hold any of these:

```json
{
  "skip": "why it cannot be listed",
  "use": "dokploy",
  "variables": [{ "name": "ADMIN_EMAIL", "make": "email" }],
  "compose": { "services": { "app": { "image": "app:2.1", "restart": null } } },
  "web": [{ "service": "app", "port": 3000, "domain": "main_domain", "path": "/" }],
  "needs": [],
  "notSecret": ["how a harmless value starts"],
  "test": { "values": { "API_KEY": "test" }, "timeoutSeconds": 600 }
}
```

`name`, `description`, `tags`, `docs` and `files` replace the original ones. No text that people read
may name the platform a template was written for; a test checks this. The credits stay.

`compose` is merged into the file: objects merge, `null` removes, anything else replaces. `use` picks
the other collection's version. Change what is wrong in the converter instead, with a test, when many
templates fail the same way.

No template may hold a password, key or token of its own: every install would share it. The converter
gives each fixed one its own variable, so that Podnest makes a new one at each install. What it
cannot replace, such as a hash or a key of a special form, needs a fix, or the template is left out.
A value that only looks like a secret goes in the fix by how it starts: `"notSecret": ["enteadmin"]`.
Look at it first: a template that shares a secret is worse than one that is missing.

After the first release, a password that a template already had must not change its variable's name,
or an update locks people out of their own database.

The converter replaces `minio/minio`, which is gone from Docker Hub, with the community fork
`pgsty/minio`.

## The format

`compose.yaml` takes every changing value as `${NAME}`. Mounted files are under `./files/`.

`template.json`:

| Field | Meaning |
|---|---|
| `slug`, `name`, `description`, `category`, `tags`, `docs`, `version` | For the list |
| `source` | Collection, file, commit and license it came from |
| `also` | The same service in the other collection |
| `needs` | Power it asks for: `docker_socket`, `privileged`, `host_network`, `host_pid`, `host_path`, `devices`, `cap_add`, `gpu`, `ports`. Show this to the person before installing |
| `web` | `service`, `port`, `path`, and the variable holding the `domain`. Services with the same `domain` and different paths share one address. `strip: true`: the service does not get the `path` in front |
| `variables` | How to fill the env file, see below |
| `files` | `path` and `content` of each file to write under `files/`. Replace `${NAME}` with the value |

A variable has a `make` or a `value`:

| `make` | Result |
|---|---|
| `domain` | A new web address |
| `password`, `string`, `symbols`, `lowercase` | Random text of `length` |
| `base64` | `length` random bytes in base64 |
| `hex` | Random hex of `length` characters |
| `uuid`, `username`, `email`, `port` | What the name says |
| `timestamp` | Now, or `at`, in `unit` `s` or `ms` |
| `jwt` | A token signed with the variable named in `secret`, with `role` or the JSON in `payload` |
| `input` | The person fills it in. `required` marks what cannot be empty; `value` is the default. Leave it out of the env file when empty, so that the default in compose applies |

A `value` may point at other variables, and at `${PODNEST_SCHEME}` (`https`).
`converter/src/render.ts` is the reference for filling them in.

## Credit

The catalog is adapted from [Dokploy's templates](https://github.com/Dokploy/templates) (MIT) and
[Coolify](https://github.com/coollabsio/coolify) (Apache 2.0). Their notices are in `licenses/`, and
`source` in each `template.json` names the file and commit. Neither project's logos are copied.
