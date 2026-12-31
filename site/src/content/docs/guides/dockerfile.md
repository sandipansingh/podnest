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
