# Start-testing templates

## Skip these 50

The converter's thread tests the most used ones:

```
uptime-kuma n8n wordpress-with-mariadb wordpress nextcloud ghost gitea vaultwarden grafana metabase
supabase appwrite pocketbase directus strapi plausible umami minio nocodb appsmith tooljet odoo
jellyfin immich paperless-ngx code-server portainer adminer phpmyadmin pgadmin redis-insight
rabbitmq meilisearch typesense qdrant open-webui flowise langflow searxng excalidraw stirling-pdf
it-tools freshrss miniflux actualbudget mattermost rocketchat listmonk chatwoot outline
```

## Test one template

Needs Node 22.18 or newer, and Docker running (start `dockerd` in the background if it is not).

```
cd templates/converter
npm ci
npm run check -- <slug> --timeout 300
```

It starts the template, asks each web port for a page, looks again 15 seconds later, and removes the
containers and their data. To do several, name them all, or use `--letters a-c`. **Leave out the 50
above when you use `--letters`, which includes them.** Add `--prune-images` to save disk. It deletes
every unused image on the machine.

## Test many on GitHub's machines

The workflow `templates` starts each named template on a machine of its own, without the limits of
the cloud machines below. Start it by hand, wait, and copy the files of `template-checks` into
`templates/checks`:

```
gh workflow run templates -f templates="ghost n8n"
gh run download <run> -n template-checks -D templates/checks
```

A template whose machine was stopped has no file. Do not write one for it.

## Record the result

The command writes `templates/checks/<slug>.json`, one file per template. Commit that file, also when
it failed. **Never add results to a shared list**, and do not commit `report.json`.

`"ok": true` means it may be listed. A reason that starts with `not tested:` says nothing about the
template: it needs power over the server, a test value, or a host this machine cannot reach.

## Fix a failure

1. Write `templates/fixes/<slug>.json`. The format is in [README.md](README.md).
2. Convert again, from the same versions of both collections:

   ```
   git clone https://github.com/Dokploy/templates /tmp/dokploy-templates
   git -C /tmp/dokploy-templates checkout -q 9e71cec2cc25d4144104d494992edcd5c63852b3
   git clone https://github.com/coollabsio/coolify /tmp/coolify
   git -C /tmp/coolify checkout -q 077debbb7ba728a12332f3243424d8cc425e1121
   npm run convert -- --dokploy /tmp/dokploy-templates --coolify /tmp/coolify
   ```

3. Run `check` again. Commit the fix, the result and `catalog/<slug>/` only.

If many templates fail the same way, the converter is wrong. Tell the converter's thread and do not
change `converter/` yourself.

## Known limits of cloud test machines

- **Some downloads are refused.** Images on `lscr.io`, and many on `ghcr.io`, cannot be fetched
  until the environment's network settings allow their hosts. The result says `not tested`.
- **Downloads at start fail.** Containers do not trust the cloud machine's proxy certificate, so an app
  that downloads something when it starts fails with a certificate error. In its result file, change
  the reason to start with `not tested:`, for example `not tested: downloads at start, and the
  proxy's certificate is not trusted`. It is not a fault in the template.
- **`minio/minio` is gone from Docker Hub.** The converter replaces it with `pgsty/minio`, so no fix
  is needed.
- **No IPv6.** An app that listens on `::` fails with "address family not supported" or similar.
  Set it to listen on `0.0.0.0` in its fix. See `fixes/n8n.json` and `fixes/ghost.json`.
