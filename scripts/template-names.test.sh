#!/usr/bin/env bash
# Tests for template-names.sh.
set -uo pipefail
cd "$(dirname "$0")"
failed=0

expect() { # expect <list> <output, or "refused">
  local got
  got=$(./template-names.sh "$1" 2>/dev/null) || got=refused
  if [ "$got" != "$2" ]; then echo "template-names: '$1': expected $2, got $got" >&2; failed=1; fi
}

expect "n8n ghost" 'names=["ghost","n8n"]'
expect $'n8n, n8n\nghost' 'names=["ghost","n8n"]'
expect "" refused
expect "no-such-template" refused
expect "../catalog/n8n" refused
expect '$(id)' refused
expect "n8n;id" refused
expect "$(ls ../templates/catalog | head -251 | tr '\n' ' ')" refused

[ $failed -eq 0 ] && echo "template-names: ok"
exit $failed
