---
title: Volumes
description: Keep files between deploys, such as uploads.
sidebar:
  order: 5
---

Every deploy starts with fresh files. A **volume** is a folder that stays.

1. Open the app and choose **Volumes**, then **Add volume**.
2. Give it a name, and the whole path of the folder inside the app, such as `/app/uploads`.
3. Deploy or restart the app.

## Know this first

- **Podnest does not back up volumes of apps yet.**
- The old and the new version use a volume together for some seconds during a deploy.
- If your image does not run as root, a new folder can belong to root, unless the image already has
  that folder.
