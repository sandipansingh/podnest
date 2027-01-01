---
title: Move a project to another team
description: Hand a project over, such as from an agency to its client.
sidebar:
  order: 3
---

:::caution
This is **experimental** and comes after version 0.1.5-preview.4.
:::

Apps and databases go on running when their project moves to another team.

Open the project's settings and find **Team**, then choose **Move project**. You see it if you may
delete the project and may make projects in the other team.

Before anything moves, Podnest shows:

- **Change this first:** what stands in the way, such as a running deploy, an open preview or an env
  var from a secret store of the old team.
- **Podnest has to clean up first:** for example, earlier versions that hold the old team's env vars
  are removed. Nobody can go back to them.
- **Stays with the old team, or ends:** such as its connections to Git hosts and registries, and the
  access of people who were added only to this project.

Read the list to the end. After the move:

- Nothing deploys by itself. Look at the source of each app, and choose it again where Podnest asks.
- People of the old team may still know passwords and env vars. Change them.
- **Undo** moves the project back, but not what it lost on the way.
