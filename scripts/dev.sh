#!/usr/bin/env bash
# Runs Podnest on this machine, for `make dev`. Everything it saves is in ./data.
#   Dashboard: http://localhost:5173 (changes show at once)
#   Apps:      https://<name>.apps.localhost:8443
# After a change in Rust, stop it with Ctrl+C and start it again.
set -euo pipefail
cd "$(dirname "$0")/.."

caddy_image="$(sed -n 's/^CADDY_IMAGE=//p' install/server/versions.env)"
export PODNEST_DATA_DIR="$PWD/data"
export PODNEST_WEB_ADDR=127.0.0.1:3000
export PODNEST_ENGINE_SOCKET="$PWD/data/run/engine/engine.sock"
export PODNEST_CADDY_SOCKET="$PWD/data/run/caddy/admin.sock"
export PODNEST_APPS_DOMAIN="${PODNEST_APPS_DOMAIN:-apps.localhost}"
export PODNEST_TLS=internal

if docker container inspect podnest-caddy >/dev/null 2>&1; then
  echo "A container named podnest-caddy exists already. Is Podnest running on this machine?" >&2
  exit 1
fi

mkdir -p data/run/engine data/run/caddy data/caddy/data data/caddy/config
cargo build -p podnest-server

pids=()
stop() {
  trap - EXIT INT TERM
  [ ${#pids[@]} -eq 0 ] || kill "${pids[@]}" 2>/dev/null || true
  docker rm -f podnest-caddy >/dev/null 2>&1 || true
  wait
}
trap stop EXIT
trap 'exit 130' INT TERM

sed -e 's|@DASHBOARD_DOMAIN@|podnest.localhost|' -e 's|@ISSUERS@|{ "module": "internal" }|' \
  install/server/caddy.json >data/caddy.json
docker network inspect podnest >/dev/null 2>&1 || docker network create podnest >/dev/null
docker run -d --name podnest-caddy --network podnest --user "$(id -u):$(id -g)" \
  -p 127.0.0.1:8080:80 -p 127.0.0.1:8443:443 \
  -v "$PWD/data/caddy.json:/etc/caddy/caddy.json:ro" \
  -v "$PWD/data/caddy/data:/data" -v "$PWD/data/caddy/config:/config" \
  -v "$PWD/data/run/caddy:/run/caddy" \
  "$caddy_image" caddy run --config /etc/caddy/caddy.json --resume >/dev/null

# The same one-time code the installer writes. `web` deletes it once there is an owner.
if [ ! -e data/podnest.db ]; then
  (umask 077 && head -c 32 /dev/urandom | base64 | tr -d '+/=\n' >data/setup-token)
fi

target/debug/podnest-server engine &
pids+=($!)
target/debug/podnest-server web &
pids+=($!)
npm --prefix dashboard run dev -- --strictPort &
pids+=($!)

if [ -s data/setup-token ]; then
  echo "Create the first account: http://localhost:5173/setup?token=$(cat data/setup-token)"
fi
# Ends when one of them ends, so that a crash is not missed.
wait -n
