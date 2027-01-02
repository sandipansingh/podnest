---
title: Docker Compose projects
description: Run several services from one Compose file, pasted in or from Git.
---

A Compose project runs the services of one Compose file together. Use it when your app needs more
than one container.

Podnest is an early preview. These pages describe what is in the main branch, which can be newer
than the preview.

## Create one

1. Open your project and choose **New Compose project**.
2. Give it a **name** and pick the **environment**.
3. Choose where the file comes from:
   - **I paste it in**, or
   - **Git repository**: an address, or `owner/name` for GitHub, with the branch and the path of the
     file. Leave the path empty if the file has one of the usual names.
4. Under **Values**, give each `${NAME}` in the file a value, one `NAME=value` on each line. They
   are saved as secret environment variables.
5. Choose **Create and deploy**, or **Create without deploying**.

For example:

```yaml
services:
  web:
    image: nginx:1.29
    ports: ["80"]
```

For a private repository, [connect your Git account](/docs/git/) first.

## Web addresses

Podnest gives a web address to the services that visitors should see. In **More settings** or the
**Settings** tab, say which service and port each page uses. You can also set a health check path: a
deploy goes live when it answers. Without any pages listed, Podnest takes the only service with an
open port, if there is just one. If that port does not speak HTTP, such as that of a game, the
project goes live without a page. Some programs refuse plain HTTP at their port: switch on **It
speaks only HTTPS inside** for that page.

The first page is `name.` followed by your apps domain. Others are `name--service.` followed by it.
If a service has a second page, that one also gets its port, such as `name--service-9001.`.

You can add your own domain on the **Domains** tab. If the project has several
pages, choose there which one the domain leads to. This works for one-click services too.

`ports` in the file are **not** opened on the server. Turn on **Open its ports on the server** only
for things that are not websites, such as a game server. Everyone on the internet can then reach
them. This includes UDP ports, such as `53:53/udp`. A project from before Podnest could do that opens
them with its next deploy.

Ports that the file keeps on the server stay there: `127.0.0.1:8080:80`, `[::1]:8080:80` or
`host_ip: 127.0.0.1` answer only at `127.0.0.1` on the server, for example for an SSH tunnel. Any other
address in front, also an empty one, is refused, because Podnest cannot open a port at just one address.

## Services talk to each other

Inside the project, services reach each other by their names in the file. Other services in the same
environment use `project--service`.

## Deploys

Each deploy is a version of the whole project. For a file from a connected Git repository, a push
deploys it. In its settings you can choose that only some folders or a new tag deploy it, [as for
apps](/docs/apps/auto-deploy/). A container whose image did not change keeps running.

**Most updates have a short downtime**, because changed containers stop before the new ones start. A
web page with no volume, server folder or published port, whose project files did not change, is
updated without one: the old and the new container run together for some seconds. To stop that, put
`deploy: { update_config: { order: stop-first } }` on the service in your file. This is experimental.

For images that need a login, see [Private images](/docs/apps/private-images/#for-a-compose-project).

Changes to the settings or environment variables are used by the next deploy. You can go back to an
earlier deploy that worked. The data in the volumes does not go back with it.

## Stop, restart and delete

You can stop, start and restart the whole project, or restart one of its services alone. Its data
stays. Deleting it stops all services, and its addresses no longer answer. You can restore it from the
bin for a while.

## Volumes

Once the project is live, its **Overview** lists its volumes, and for each one the service that uses
it and the folder it has there.

## Backups

The project's **Backups** tab saves its volumes, from version 0.1.5-preview.2. A newer version can
also back up [one database inside the project](/docs/databases/backups/#a-database-inside-a-compose-project)
while it runs.

## Not there yet

- Switching a project between a pasted file and Git.
