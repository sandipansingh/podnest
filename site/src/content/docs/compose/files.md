---
title: What a Compose file can use
description: What Podnest accepts, leaves out and refuses in a Compose file.
---

Podnest reads your file and runs the containers itself. It refuses anything that would give a project
control over the server. A key it does not know is refused too, and the message names it.

## Accepted

`image`, `build` (from the project's own folder, with `context`, `dockerfile`, `dockerfile_inline`,
`args`, `target` and `secrets`), `command`, `entrypoint`, `environment`,
`env_file`, `volumes`, `tmpfs`, `secrets`, `configs`, `ports`, `expose`, `depends_on`, `healthcheck`,
`restart`, `networks`, `links`, `container_name`, `hostname`, `user`, `working_dir`, `deploy`,
`mem_limit`, `cpus`, `shm_size`, `ulimits`, `sysctls`, `extra_hosts`, `init`, `tty`, `stdin_open`,
`read_only`, `stop_signal`, `stop_grace_period`, `cap_drop` and `profiles`. Some of them accept only
safe values.

In a repository, a path may lead above the folder of the Compose file, as in `../conf`, but not out of
the repository or out of the folder that you chose in it.

A project from Git can have several Compose files. Write their paths with a colon between them, as in
`compose.yaml:compose.prod.yaml`. A later one adds to those before it or changes them, by the rules of
Docker Compose, and paths start at the folder of the first one. The tags `!reset` and `!override` are
not supported. Podnest checks what comes out, like any other file.

A project from Git can have files of its own, such as a `./secret.conf` that must not be in the
repository. Write them in the form for a new project, or later under **Settings**, **Open its files**.
`${NAME}` in them is filled in. They take the place of a file with the same path in the repository, in
builds too. Previews of pull requests do not get them.

A service without `build` whose `image` another service builds runs that same image. It is never
downloaded then. A build gets only the environment variables that **The build sees it too** is on for,
and what `args` names.

A value in `.env` or another `env_file` can use those before it and the project's own, as in
`URL=postgres://${DB_USER}@db`. Write `$$` for a plain `$`, or put the value in single quotes. A
version from before Podnest did this keeps its values until the next deploy.

A service without `restart` that ends without an error is a task: it runs once with each version.
Podnest learns this at the first deploy, where it runs a few times. Write `restart: "no"` to avoid
that, or `restart: always` for one that should always run.

All services share the network of their environment. So `internal`, `external`, fixed addresses and
separate networks have no effect, and the plan says so.

When a container has to end, it gets 10 seconds, or its `stop_grace_period` of up to 10 minutes.

A service in a profile is left out, unless the environment variable `COMPOSE_PROFILES` names the
profile. It can name several, as in `debug,mail`, or all with `*`.

Some keys are left out with a note, because Podnest decides them or they make no difference. Examples
are `logging`, `labels`, `dns`, `platform`, `pull_policy` and `scale`.

`deploy: { replicas: 3 }` runs three copies of a service on the same server, up to 10, and visitors
are shared among them. Each request goes to the copy that is least busy, so one visitor reaches
several of them. Keep sign-ins and the like in a database that all copies use. Each copy may use the
memory of its service, and all of them count in the limits of your team. A service that keeps data,
opens a port of the server or is a task runs once, and the log of the deploy says so. After an
update without a downtime, other services in the project reach only the first copy by the name of
the service. If you only raise the number, the new copies get visitors as soon as they listen, also
while they still warm up.

Up to 0.1.5-preview.12 one copy could get nearly all visitors. **After the update to 0.1.5-preview.13** they
reach all copies, without a new deploy. If your service keeps sign-ins in its own memory, visitors can be
signed out again and again then. Keep the sign-ins in a shared database, or run one copy.

## Refused

- `privileged`, `network_mode` (other than `bridge`; an [app](/docs/apps/host-network/) can have `host`), `pid`, `ipc`, `uts`, `userns_mode`, `cgroup`,
  `cgroup_parent`, `devices` and `device_cgroup_rules`.
- `cap_add` with a right beyond those every container already has.
- `security_opt`, other than `no-new-privileges`.
- Volume drivers other than `local`, and external volumes.
- A dot in a service or container name.
- A build from a remote address.

## Folders of the server

A file cannot use a folder of the server, apart from reading `/etc/localtime` and `/etc/timezone`.
The owner of the install can allow folders in the settings of the project, one on each line, with
`:ro` at the end to allow reading only. A new or changed folder needs a new yes.

:::caution
Once a folder is allowed, everyone who can deploy this project, push to its repository or change its
environment variables can use it. A value for `${NAME}` can change which folder is used.
:::

## Sizes and limits

- The file can be up to 1 MB, with up to 100 services. An environment has room for 60 containers that
  run at the same time, together with its apps and databases.
- Files next to the file, such as `./nginx.conf`, can be up to 4 MB together per version.
- **Memory in MB for each service** applies to services without a limit of their own in the file.
- **Seconds until everything must work**: a version that takes longer does not go live.
- A team's limits for memory and CPU count the sum of the whole file.
