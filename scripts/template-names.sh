#!/usr/bin/env bash
# Turns a typed list of templates into the list of jobs for .github/workflows/templates.yml.
# Usage: scripts/template-names.sh "n8n ghost" prints names=["ghost","n8n"]
set -euo pipefail
cd "$(dirname "$0")/.."

names=()
while IFS= read -r name; do
  [ -n "$name" ] || continue
  # The names go into commands and file names, so only those of real folders are let through.
  if ! [[ "$name" =~ ^[a-z0-9][a-z0-9._-]*$ ]] || [ ! -f "templates/catalog/$name/template.json" ]; then
    printf 'There is no template called %q.\n' "$name" >&2
    exit 1
  fi
  names+=("$name")
done < <(tr -s ' ,\n\t' '\n' <<<"${1:-}" | sort -u)

# GitHub allows 256 jobs in one list.
if [ ${#names[@]} -eq 0 ] || [ ${#names[@]} -gt 250 ]; then
  echo "Name between 1 and 250 templates. These are ${#names[@]}." >&2
  exit 1
fi
printf 'names=%s\n' "$(jq -cn '$ARGS.positional' --args "${names[@]}")"
