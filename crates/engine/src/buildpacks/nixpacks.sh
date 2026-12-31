# Writes how Nixpacks would build the app in /app. The arguments name its env vars.
set -eu
# An app's own folder of this name would mix with what Nixpacks writes.
rm -rf /app/.nixpacks
mkdir /found
nixpacks plan /app --format json "$@" > /plan.json || exit 20
nixpacks build /app --out /out --cache-key app "$@" || exit 20
cp -r /out/.nixpacks/. /found
mv /plan.json /found/plan.json
