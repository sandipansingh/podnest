#!/usr/bin/env bash
# Prints the licenses of the libraries inside the program podnest. They ask to be passed on with it.
# Usage: crates/cli/install/licenses.sh <target>, such as x86_64-apple-darwin
set -euo pipefail

sources="${CARGO_HOME:-$HOME/.cargo}/registry/src"
echo 'podnest contains the libraries below, under these licenses.'
cargo tree --locked -p podnest-cli --target "$1" -e normal --prefix none --no-dedupe -f '{p}|{l}' |
  tr -d '\r' | sort -u | while IFS='|' read -r library license; do
  read -r name version _ <<<"$library"
  [[ $name != podnest-* ]] || continue
  printf '\n==== %s %s: %s\n' "$name" "${version#v}" "$license"
  find "$sources"/*/"$name-${version#v}" -maxdepth 1 -type f \
    \( -iname 'licen[sc]e*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' \) \
    -exec cat {} +
done
