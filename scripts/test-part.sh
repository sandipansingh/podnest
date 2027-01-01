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
    # From Cargo itself, so that a new test file never has to be added to a list. These are only the
    # slow ones, with their seconds on GitHub, so that they do not meet in one part. Any other file
    # counts as 30. A number that is out of date makes one part longer, but leaves out no test.
    slow="
      backups:780 deploy:400 backups_own:300 template_updates:270 previews:230 app_docker:220
      compose:200 backups_projects:200 crons:190 rollback_with_database:190 databases:190 git:180
      backups_inside:160 app_sleep:160 copies:160 servers:140 long_stop:130 self_heal:120 undo:110
      before:110 git_polls:110 hole_watch:110 autoscale:100 second_server:100 domains:100
      make_room:100 reach:80 deploy_times:80 deploy_waits:80 connected_databases:80 image_scan:80
      routes:80 deploys_beside:70 tunnel:60 site_rules:60
    "
    # The slowest first, each to the part that has the least so far. engine-1 begins with the tests
    # inside the code and one that only runs on GitHub.
    names="$(cargo metadata --no-deps --format-version 1 | jq -r --arg slow "$slow" --arg part "$1" '
      ($slow | [scan("(\\w+):(\\d+)") | {(.[0]): (.[1] | tonumber)}] | add) as $seconds
      | [.packages[] | select(.name == "podnest-engine") | .targets[]
        | select(.kind == ["test"]) | {name, seconds: ($seconds[.name] // 30)}]
      | sort_by(-.seconds, .name)
      | reduce .[] as $file ([range(5) | {seconds: (if . == 0 then 70 else 0 end), names: []}];
          (to_entries | min_by(.value.seconds).key) as $least
          | .[$least].seconds += $file.seconds
          | .[$least].names += [$file.name])
      | .[($part | ltrimstr("engine-") | tonumber) - 1].names[]')"
    [ -n "$names" ] || { echo "No tests of engine were found." >&2; exit 1; }
    args=(-p podnest-engine)
    [ "$1" != engine-1 ] || args+=(--lib)
    for name in $names; do args+=(--test "$name"); done
    ;;
  *) echo "Which part? others, api or engine-1 to engine-5" >&2; exit 1 ;;
esac
if [ "${2:-}" = --list ]; then echo "${args[@]}"; else scripts/test.sh "${args[@]}"; fi
