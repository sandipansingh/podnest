#!/usr/bin/env bash
# Stops a pull request from changing a shared part by accident. See "Shared parts" in docs/areas.md.
# Usage: git diff --name-only <base>...HEAD | scripts/check-shared.sh "<pull request title>"
# With SHARED=note it only says so. GitHub uses that for pull requests that are not a batch, because
# an Integrator still has to accept those files. For a batch, the last step before main, it fails.
set -euo pipefail

title="${1:-}"
found=()
while IFS= read -r file; do
  case "$file" in
    # An area's own files, and its crate's list of libraries.
    crates/actions/src/areas/* | crates/actions/Cargo.toml) ;;
    crates/api/src/routes/*) ;;
    crates/core/* | crates/db/* | crates/actions/*) found+=("$file") ;;
    crates/api/src/*.rs) found+=("$file") ;;
    crates/integrations/src/*/mod.rs | crates/integrations/src/lib.rs) found+=("$file") ;;
    CLAUDE.md | Makefile | Cargo.toml | rust-toolchain.toml | rustfmt.toml) found+=("$file") ;;
    scripts/* | .github/*) found+=("$file") ;;
  esac
done

if [ ${#found[@]} -eq 0 ]; then
  echo "shared parts: not touched"
elif [[ "$title" == "[shared]"* ]]; then
  echo "shared parts: ${#found[@]} files changed, allowed by the title"
elif [ "${SHARED:-}" = note ]; then
  echo "::warning title=An Integrator has to accept this::Shared files are changed: ${found[*]}"
else
  echo "These files are shared, and only an Integrator changes them:" >&2
  printf '  %s\n' "${found[@]}" >&2
  echo "Ask the coordinator, or start the title with [shared] if this is that change." >&2
  exit 1
fi
