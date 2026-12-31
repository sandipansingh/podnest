---
title: Dockerfile
description: Deploy anything that has a Dockerfile.
---

If your repository has a Dockerfile, Podnest can build it. The
[sample](https://github.com/sandipansingh/podnest/tree/main/samples/dockerfile) serves a page with
Nginx:

```dockerfile
FROM nginx:1.31-alpine
# The image fills ${PORT} into this template when the container starts.
ENV PORT=8080
COPY default.conf.template /etc/nginx/templates/default.conf.template
COPY index.html /usr/share/nginx/html/index.html
```

1. Choose **New app** and give the repository.
2. Under **How to build**, choose **Dockerfile** and give its path if it is not `Dockerfile`.
3. Deploy.

Your app must listen on `0.0.0.0` at the port in `PORT`. A Dockerfile may only name
`docker/dockerfile` in its `# syntax` line. For a private base image, see
[Private images](/docs/apps/private-images/#for-a-dockerfile).

## Paste a Dockerfile

Without a repository, paste the text into the dashboard. This works from version 0.1.5-preview.4.

1. Choose **New app**, then **Dockerfile**.
2. Paste the text, give the app a name, and choose **Create and deploy**.

There are no files beside a pasted Dockerfile, so `COPY . .` cannot work. Podnest tells you which line
needs a file. Write small files in the Dockerfile itself, or get your code from the internet:

```dockerfile
FROM nginx:1.31-alpine
COPY <<EOF /usr/share/nginx/html/index.html
<h1>Hello</h1>
EOF
```

- To change it, open the app's **Settings** and choose **Open the Dockerfile**. The next deploy uses
  what you save.
- Each deploy keeps its own text. Open a deploy and choose **Dockerfile** to read it, or to use it
  again.
- The text is stored encrypted, and only people who may change the app can open it. The audit log
  says who did. Its lines can still show in the build log, so put passwords in env vars.
- It can have at most 64 KB, and it is built on your server, not on GitHub.
- To paste a Compose file instead, see [Compose projects](/docs/compose/).
