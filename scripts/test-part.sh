#!/usr/bin/env bash
# Runs one part of the tests, so that GitHub can run the parts side by side. Together they are
# everything that `make test` runs: engine-1 to engine-5, api for what changes things and what answers
# the dashboard, and others for the rest.
set -euo pipefail
cd "$(dirname "$0")/.."

case "${1:-}" in
  api) args=(-p podnest-actions -p podnest-api) ;;
  others)
    args=(--workspace --exclude podnest-engine --exclude podnest-actions --exclude podnest-api)
    ;;
  engine-[1-5])
    # In turns, and from Cargo itself, so that a new test file never has to be added to a list.
    mapfile -t names < <(cargo metadata --no-deps --format-version 1 | jq -r '
      .packages[] | select(.name == "podnest-engine") | .targets[]
      | select(.kind == ["test"]) | .name' | sort)
    [ "${#names[@]}" -gt 0 ] || { echo "No tests of engine were found." >&2; exit 1; }
    args=(-p podnest-engine)
    [ "$1" != engine-1 ] || args+=(--lib)
    for i in "${!names[@]}"; do
      [ $((i % 5 + 1)) != "${1#engine-}" ] || args+=(--test "${names[i]}")
    done
    ;;
  *) echo "Which part? others, api or engine-1 to engine-5" >&2; exit 1 ;;
esac
if [ "${2:-}" = --list ]; then echo "${args[@]}"; else scripts/test.sh "${args[@]}"; fi
