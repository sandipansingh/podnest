#!/usr/bin/env bash
# Runs all tests with one PostgreSQL container, which is removed afterwards.
# Extra arguments go to cargo test, such as: scripts/test.sh -p podnest-db
set -euo pipefail
cd "$(dirname "$0")/.."

if ! docker info >/dev/null 2>&1; then
  echo "Tests need Docker, and it is not running. Start it first: dockerd &" >&2
  exit 1
fi

name="podnest-test-postgres-$$"
trap 'docker rm -f -v "$name" >/dev/null 2>&1 || true' EXIT
# The data is thrown away, so it stays in memory and skips waiting for the disk.
docker run -d --name "$name" -e POSTGRES_PASSWORD=podnest -p 127.0.0.1::5432 \
  --tmpfs /var/lib/postgresql/data postgres:17-alpine \
  -c fsync=off -c full_page_writes=off -c max_connections=500 >/dev/null
port="$(docker port "$name" 5432/tcp | head -1 | sed 's/.*://')"

for _ in $(seq 60); do
  # Asked over the network, because the first start of the image listens only on its own socket.
  docker exec "$name" pg_isready -q -h 127.0.0.1 -U postgres && ready=1 && break
  sleep 0.5
done
[ "${ready:-}" ] || { echo "PostgreSQL did not start in 30 seconds." >&2; docker logs "$name" >&2; exit 1; }

export PODNEST_TEST_POSTGRES_URL="postgres://postgres:podnest@127.0.0.1:$port/postgres"
[ $# -gt 0 ] || set -- --workspace
# One failure does not hide the next: a whole run on GitHub takes over 20 minutes.
cargo test --no-fail-fast "$@"
