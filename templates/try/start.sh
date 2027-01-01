#!/usr/bin/env bash
# Starts a whole Podnest for try.mjs on this machine, without the installer: `web`, `engine` and Caddy.
# Only for a temporary machine: it removes the container podnest-caddy and the folder it gets.
set -euo pipefail
folder=${1:?a folder for its data} program=${2:?the podnest-server to start}
server=$(cd "$(dirname "$0")/../../install/server" && pwd)
mkdir -p "$(dirname "$folder")"
rm -rf "$folder"
mkdir -p "$folder"/{data,run/caddy,caddy/data,caddy/config}
printf a-setup-token-for-tests >"$folder/data/setup-token"
# shellcheck source=/dev/null
. "$server/versions.env"
sed 's/@DASHBOARD_DOMAIN@/podnest.test/; s/@ISSUERS@/{ "module": "internal" }/' \
  "$server/caddy.json" >"$folder/caddy.json"
docker rm -fv podnest-caddy >/dev/null 2>&1 || true
docker network inspect podnest >/dev/null 2>&1 || docker network create podnest >/dev/null
docker run -d --name podnest-caddy --network podnest -p 127.0.0.1:8443:443 \
  -v "$folder/caddy.json:/etc/caddy/caddy.json:ro" \
  -v "$folder/caddy/data:/data" -v "$folder/caddy/config:/config" -v "$folder/run/caddy:/run/caddy" \
  "$CADDY_IMAGE" caddy run --config /etc/caddy/caddy.json --resume >/dev/null
export PODNEST_DATA_DIR="$folder/data" PODNEST_WEB_ADDR=127.0.0.1:3111 \
  PODNEST_ENGINE_SOCKET="$folder/run/engine.sock" PODNEST_CADDY_SOCKET="$folder/run/caddy/admin.sock" \
  PODNEST_APPS_DOMAIN=apps.test PODNEST_TLS=internal
for part in web engine; do
  nohup "$program" "$part" >"$folder/$part.log" 2>&1 &
  echo $! >"$folder/$part.pid"
done
for _ in $(seq 60); do
  curl -fsS http://127.0.0.1:3111/api/v1/system/health >/dev/null 2>&1 && exit 0
  sleep 1
done
echo "Podnest did not start:" >&2
tail -n 30 "$folder"/*.log >&2
exit 1
