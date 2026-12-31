# Runs the steps "detect" and "build" of Cloud Native Buildpacks. The steps around them need Docker
# or a registry, so their part is done here: bring back the layers that the last build kept, keep
# those of this one, and leave only what the app needs to run.
set -eu

# Prints a layer's file without its table "types", which each build must set anew.
without_types() {
  awk '/^[ \t]*\[/ { skip = ($0 ~ /^[ \t]*\[types\]/) } /^[ \t]*types[ \t]*=/ { next } !skip' "$1"
}

# Whether a layer's file says, such as "launch = true". The same words can be in other tables.
is() {
  awk -v want="$2" '
    /^[ \t]*\[/ { inside = ($0 ~ /^[ \t]*\[types\]/); next }
    inside || /^[ \t]*types[ \t]*=/ {
      if ($0 ~ ("(^|[{, \t])" want "[ \t]*=[ \t]*true")) found = 1
    }
    END { exit !found }' "$1"
}

for toml in /cache/layers/*/*.toml; do
  [ -f "$toml" ] || continue
  layer=${toml%.toml}
  to=/layers/${layer#/cache/layers/}
  mkdir -p "${to%/*}"
  if [ "${layer##*/}" = store ]; then
    cp "$toml" "$to.toml"
  elif [ -d "$layer" ]; then
    cp -a "$layer" "$to"
    without_types "$toml" > "$to.toml"
  fi
done

/cnb/lifecycle/detector -app /workspace -layers /layers -platform /platform || exit 20
/cnb/lifecycle/builder -app /workspace -layers /layers -platform /platform

# If this is cut off, the next build finds no file for a half layer, and ignores it.
find /cache -mindepth 3 -maxdepth 3 -name '*.toml' -delete
# Some tools, such as Go, write folders that not even their owner can change.
chmod -R u+w /cache/layers /layers 2>/dev/null || true
rm -rf /cache/layers /layers/sbom
for toml in /layers/*/*.toml; do
  [ -f "$toml" ] || continue
  layer=${toml%.toml}
  to=/cache/layers/${layer#/layers/}
  mkdir -p "${to%/*}"
  if [ "${layer##*/}" = store ]; then
    cp "$toml" "$to.toml"
  elif [ -d "$layer" ]; then
    if is "$toml" cache; then
      cp -a "$layer" "$to"
      cp "$toml" "$to.toml"
    fi
    if ! is "$toml" launch; then
      rm -rf "${layer:?}" "${toml:?}"
    fi
  fi
done

# The launcher finds out by its own name which process to start.
about=/layers/config/metadata.toml
mkdir -p /tmp/podnest-process
types=$(awk '
  /^[ \t]*\[/ { inside = ($0 ~ /^[ \t]*\[\[processes\]\]/) }
  inside && /^[ \t]*type[ \t]*=/ { gsub(/^[^"]*"|"[^"]*$/, ""); print }' "$about")
for type in $types; do
  ln -sf /cnb/lifecycle/launcher "/tmp/podnest-process/$type"
done
default=$(sed -n 's/^[ \t]*buildpack-default-process-type[ \t]*=[ \t]*"\(.*\)".*/\1/p' "$about")
[ -n "$default" ] || default=web
if [ ! -L "/tmp/podnest-process/$default" ]; then
  echo "The buildpacks named no command that starts the app."
  exit 21
fi
echo "$default" > /layers/podnest-process
