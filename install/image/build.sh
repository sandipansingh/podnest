#!/usr/bin/env bash
# Builds the Podnest image from this folder's repository. The version comes from Cargo.toml.
#
#   install/image/build.sh IMAGE [options for docker buildx build]
#
# The image gets the version as its tag. The last line printed is its full name.
set -euo pipefail
image=${1:?Usage: install/image/build.sh IMAGE [options]}
shift
root=$(cd "$(dirname "$0")/../.." && pwd)
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$root/Cargo.toml")
[ -n "$version" ] || { echo "Cargo.toml does not say the version." >&2; exit 1; }
docker buildx build -f "$root/install/image/Dockerfile" --build-arg VERSION="$version" -t "$image:$version" "$@" "$root" >&2
echo "$image:$version"
