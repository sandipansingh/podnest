#!/usr/bin/env bash
# The start test of one part of all listed services with Podnest's memory limit. What fails is tried once
# more alone, and then with 6 GB, which tells whether memory was the reason.
# Only for a temporary machine: it removes all unused images and volumes.
#   limits.sh <part, from 0> <parts> <folder for the results>
set -uo pipefail
part=$1 parts=$2 out=$3
cd "$(dirname "$0")/../converter" || exit 1
mkdir -p "$out/first" "$out/alone" "$out/more"
mapfile -t slugs < <(cd ../checks && grep -l '"ok": true' -- *.json | sed 's/\.json$//' | awk -v p="$part" -v n="$parts" 'NR % n == p')
check() { # <slug> <folder> [more options]
  local slug=$1 folder=$2
  shift 2
  timeout 1500 node src/cli.ts check "$slug" --timeout 240 "$@" | head -1
  cp "../checks/$slug.json" "$out/$folder/"
}
clean() { docker system prune -af --volumes >/dev/null 2>&1; }
export -f check && export out
for ((i = 0; i < ${#slugs[@]}; i += 4)); do
  printf '%s\n' "${slugs[@]:i:4}" | xargs -P2 -I{} bash -c 'check {} first'
  clean
done
for file in $(grep -l '"ok": false' "$out"/first/*.json); do
  slug=$(basename "$file" .json)
  check "$slug" alone
  grep -q '"ok": false' "$out/alone/$slug.json" && check "$slug" more --memory 6144
  clean
done
exit 0
