---
title: Export to Docker Compose
description: Take a project out of Podnest as plain Docker Compose files.
---

You can leave with your project. The export holds a folder for each environment with a
`compose.yaml`, an `.env` file and a `README.md` that says how to run it with Docker Compose.

Open the project's **Settings**, choose **Export project**, then **Without Podnest, with Docker
Compose** and **Download**. You get a zip file.

You can also ask the [API](/docs/tools/api/). Find the project's id with `podnest api GET /projects`.

| Route | Holds |
|---|---|
| `GET /projects/{id}/export?format=compose` | Apps and databases, with no secrets |
| `POST /projects/{id}/export` | Also Compose projects and one-click services. With `{"with_secrets": true}`, all values |

```sh
podnest api GET "/projects/prj_.../export?format=compose" > export.json
```

The answer is JSON. Its `files` object maps each path to the text of the file.

The second route needs a role that may export the project. The **Members** role cannot do it, an AI
is refused, and an API key never gets secret values.

## What is not in an export

- The data. Databases start empty, so download a backup of each one and load it.
- Domains, previews, the login gate, visitor passwords, IP rules, headers, redirects and scheduled
  jobs.
- The images of your apps. The `README.md` has the command that copies each one, so do that before
  you delete the app or its server.

A password that is typed into a start command or into a file of a Compose project cannot be found, so
read the files before you share them.

To bring an existing Compose file into Podnest, [create a Compose project](/docs/compose/).
