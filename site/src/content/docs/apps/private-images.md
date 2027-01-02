---
title: Private images
description: Use images from a registry that needs a login.
sidebar:
  order: 13
---

:::caution
Experimental. Not tried with a real registry account.
:::

## Save the login

Choose **Settings**, then **Connections**, then **New connection**. Under **Image registries**,
choose Docker Hub, GitHub, GitLab, Amazon ECR, Google Cloud, Azure or **Other registry**, fill in the
fields and save.

Give the registry a token that can only read images. Podnest does not try the login when you save it.
Choose **Test** next to the connection to see whether the registry accepts it.

## For an app that runs a ready image

When you create the app, or in its **Settings**, choose the connection under **Download it with**,
below the field **Image**. **Choose a version** lists the versions that the registry has of the image you
typed. Then deploy.

Podnest sends the login only to the registry of the connection. An image from another registry is
refused.

## For a Dockerfile

If your `Dockerfile` starts from a private image, open the app's **Settings**. Under **Build**, write
the image in the field for its registry, **Private base images from** and the name of the connection.
Write one image on each line, in small letters and without a version, such as `ghcr.io/acme/base`.

- **Whoever can push to the repository, or change the app's patch, can read everything in the listed
  images.** List only what that is fine for.
- Such builds have no cache, so they are slower.
- Previews of forks never get these images.
- [Builds on GitHub](/docs/apps/builds/) do not get them.

## For a Compose project

In the project, tick the connection under **Registries of its private images**.

**Everyone who can deploy the project, push to its repository or change its env vars can use every
image that the login can read.**

If you have two logins for the same registry, such as one for each team, tick both. Write in each
connection under **Only for images that start with** which images it is for, such as `acme/team`.
Podnest takes the connection with the longest beginning that fits. A connection never sends its login
for an image outside its beginning. `acme` is for `acme/shop`, but not for `acme-2/shop`. If two fit
equally well, the deploy stops and says so. Amazon ECR and Google Cloud do not have this field.

If a `Dockerfile` of the project starts from a private image, list it in the project under
**Private base images from** and the name of the connection, one on each line and without a version.
This works from version 0.1.5-preview.3.

## For a one-click service

See [private images of one-click services](/docs/compose/one-click/#private-images).

## Limits

- A wrong or missing login can show as "was not found".
- While a private image downloads, a build of another team on the same server that already knows the
  image's full digest could get it. Do not share a server with teams you do not trust.
