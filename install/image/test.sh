#!/usr/bin/env bash
# Installs, updates, goes back and uninstalls on THIS machine, with the real Podnest image.
# It needs root and a machine you can throw away: it removes everything Podnest has there.
#
#   PODNEST_THROWAWAY=yes install/image/test.sh [sqlite|postgres|to-postgres|lost-server|change-domain|one-line]
#
# Without an argument it runs all six. PODNEST_BUILD_ARGS is added to each docker build. What the
# scripts do when something goes wrong is tested in more detail by install/tests/on-server.sh.
set -uo pipefail
[ "${PODNEST_THROWAWAY:-}" = yes ] || { echo "Set PODNEST_THROWAWAY=yes on a machine you can throw away."; exit 2; }
[ ! -e /opt/podnest ] && [ ! -e /var/lib/podnest ] || { echo "Podnest is already here. Refusing."; exit 2; }

root=$(cd "$(dirname "$0")/../.." && pwd)
registry=127.0.0.1:5056
image=$registry/podnest
domain=deploy.podnest.test
apps=apps.podnest.test
password="correct horse battery"
asked=/var/lib/podnest/run/engine/update-request
work=$(mktemp -d)
passed=0 failed=0
export PODNEST_HEALTH_SECONDS=60

check() { # check "what should be true" command...
  local what=$1; shift
  if "$@" >"$work/check" 2>&1; then passed=$((passed + 1)); echo "  ok    $what"
  else failed=$((failed + 1)); echo "  FAIL  $what"; sed 's/^/          /' "$work/check" | tail -20; fi
}
is() { [ "$1" = "$2" ] || { echo "got: $1"; echo "expected: $2"; return 1; }; }
admin() { podnest-admin "$@" >"$work/out" 2>&1 </dev/null || { cat "$work/out"; return 1; }; }
no() { ! "$@"; }

call() { # method, path, [JSON]. Prints the body, then the status on a line of its own
  curl -ksS -m 10 --noproxy '*' --resolve "$domain:443:127.0.0.1" -b "$work/cookies" -c "$work/cookies" \
    -w '\n%{http_code}\n' -X "$1" ${3:+-H 'Content-Type: application/json' -d "$3"} "https://$domain/api/v1$2"
}
code() { call "$@" | tail -n 1; }
field() { sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p" | head -n 1; }
sign_in() { rm -f "$work/cookies"; code POST /sign-in "{\"email\":\"ada@example.com\",\"password\":\"$1\"}"; }
version() { call GET /system/version | field version; }
projects() { call GET /projects | grep -oE '"name":"[^"]*"' | tr '\n' ' '; }
new_project() { call POST /projects "{\"team_id\":\"$team\",\"name\":\"$1\"}" >/dev/null; }

# Where there is a systemd, it would be faster than this test. on-server.sh tries that part. An update starts it again.
without_systemd() { [ ! -d /run/systemd/system ] || systemctl stop podnest-update.path podnest-domains.path; }
wait_for_request() { for _ in $(seq 20); do [ -e "$asked" ] && break; sleep 0.5; done; }

first=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n 1)
second=${first%.*}.$((${first##*.} + 1))
broken=${first%.*}.$((${first##*.} + 2))

prepare() { # the part that will run, or nothing for all
  local tags="$first"
  docker rm -f podnest-test-registry >/dev/null 2>&1
  docker run -d --name podnest-test-registry -p $registry:5000 registry:2 >/dev/null || exit 2
  # shellcheck disable=SC2086
  "$root/install/image/build.sh" "$image" ${PODNEST_BUILD_ARGS:-} >"$work/build" 2>&1 || { tail -30 "$work/build"; exit 2; }
  case ${1:-} in
    to-postgres | lost-server | change-domain | one-line) ;; # these never update
    *)
      # The same code with a higher version number is the update.
      mkdir "$work/next"
      (cd "$root" && git ls-files -co --exclude-standard -z | tar -c --ignore-failed-read --null -T - 2>/dev/null) | tar -x -C "$work/next"
      sed -i "s/^version = \"$first\"/version = \"$second\"/" "$work/next/Cargo.toml"
      sed -i "/^name = \"podnest-/{n;s/\"$first\"/\"$second\"/}" "$work/next/Cargo.lock"
      # shellcheck disable=SC2086
      if ! "$work/next/install/image/build.sh" "$image" ${PODNEST_BUILD_ARGS:-} >"$work/build" 2>&1 ||
        ! printf 'FROM %s\nLABEL org.opencontainers.image.version=%s\nENTRYPOINT ["sh", "-c", "echo broken on purpose; exit 1"]\n' \
          "$image:$second" "$broken" | docker build -q -t "$image:$broken" - >>"$work/build" 2>&1; then
        tail -30 "$work/build"; exit 2
      fi
      tags+=" $second $broken"
      ;;
  esac
  for tag in $tags; do docker push -q "$image:$tag" >/dev/null || exit 2; done
}
newest() { docker pull -q "$image:$1" >/dev/null && docker tag "$image:$1" "$image:latest" && docker push -q "$image:latest" >/dev/null; }

scenario() {
  local db=$1 token page
  echo; echo "== $db"
  newest "$first"
  check "installs" bash "$root/install/install.sh" --domain $domain --apps-domain apps.podnest.test --image $image --tls internal \
    --server-ip 192.0.2.10 --yes --database "$db"
  check "health answers without signing in" is "$(code GET /system/health)" 200
  check "the dashboard is in the image" grep -q "<div id=" <(curl -ksS -m 10 --noproxy "*" --resolve "$domain:443:127.0.0.1" "https://$domain/")
  check "engine is well" is "$(curl -sS --noproxy '*' --unix-socket /var/lib/podnest/run/engine/engine.sock http://localhost/health)" '{"message":null,"status":"ok"}'
  check "says the version of the label" is "$(docker exec podnest-web podnest-server --version)" "podnest-server $first"
  check "has git, SSH and certificates for engine" docker exec podnest-engine sh -c 'git --version && ssh -G example.com && test -s /etc/ssl/certs/ca-certificates.crt'

  token=$(cat /var/lib/podnest/data/setup-token)
  rm -f "$work/cookies"
  check "the setup link makes the first account" is "$(code POST /setup "{\"token\":\"$token\",\"email\":\"ada@example.com\",\"name\":\"Ada\",\"password\":\"$password\"}")" 201
  team=$(call GET /me | grep -oE '"id":"team_[^"]*"' | cut -d'"' -f4)
  new_project one
  check "a project is saved" is "$(projects)" '"name":"one" '
  # Memory grows with use, so an unused Podnest would say too little.
  for _ in $(seq 120); do for page in me projects templates system/version; do call GET "/$page" >/dev/null & done; wait; done
  # The start of web needs 30 MB more, and it gives them back after 5 seconds (crates/server/src/memory.rs).
  # A fast machine is here before that. The first numbers are only printed, so that a growth there is seen.
  echo "  memory right after the start:"; under_150_mb | sed 's/^/          /'
  sleep 6
  check "web, engine and Caddy together stay under 150 MB" under_150_mb

  check "the one-click services are in the image" is "$(call GET /templates | grep -c '"slug"')" 1
  check "engine reaches web by the name that apps on other servers need" docker exec podnest-engine sh -c 'getent hosts podnest-web.podnest-system_database'

  newest "$second"
  without_systemd
  check "the dashboard asks for an update" is "$(code POST /system/update)" 200
  wait_for_request
  check "engine passes it to the server" is "$(cat "$asked")" latest
  check "updates" admin requested-update
  check "and says how it went" is "$(call GET /system/version | grep -o '"state":"[a-z]*"')" '"state":"done"'
  check "runs the new version" is "$(version)" "$second"
  check "still signed in, with the data" is "$(projects)" '"name":"one" '
  new_project two
  echo "$password again" | podnest-admin reset-password >"$work/out" 2>&1
  check "a password is reset from the server's terminal" grep -q 'ada@example.com is changed' "$work/out"
  check "the old session has ended" is "$(code GET /me)" 401
  check "the old password no longer works" is "$(sign_in "$password")" 401
  check "the new one does" is "$(sign_in "$password again")" 200

  newest "$broken"
  without_systemd
  check "the dashboard asks for a broken version" is "$(code POST /system/update)" 200
  wait_for_request
  check "it is refused" no admin requested-update
  check "the dashboard hears why" grep -q "\"state\":\"failed\".*\"tried\":\"$broken\"" <(call GET /system/version)
  check "and Podnest is back with its data" is "$(version) $(projects)" "$second \"name\":\"one\" \"name\":\"two\" "

  check "goes back" admin back --yes
  # The database is the old one again, and so are its password and sessions.
  sign_in "$password" >/dev/null
  check "to the version and data from before" is "$(version) $(projects)" "$first \"name\":\"one\" "

  check "uninstalls" admin uninstall --yes --remove-apps --remove-app-data --remove-podnest-data
  check "nothing is left" is "$(docker ps -aq --filter name=^podnest-web$ --filter name=^podnest-engine$ --filter name=^podnest-caddy$ --filter name=^podnest-postgres$)$(ls -d /opt/podnest /var/lib/podnest 2>/dev/null)" ""
}

to_postgres() {
  local copy
  echo; echo "== from SQLite to PostgreSQL"
  newest "$first"
  check "installs with SQLite" bash "$root/install/install.sh" --domain $domain --apps-domain apps.podnest.test --image $image --tls internal \
    --server-ip 192.0.2.10 --yes
  rm -f "$work/cookies"
  code POST /setup "{\"token\":\"$(cat /var/lib/podnest/data/setup-token)\",\"email\":\"ada@example.com\",\"name\":\"Ada\",\"password\":\"$password\"}" >/dev/null
  team=$(call GET /me | grep -oE '"id":"team_[^"]*"' | cut -d'"' -f4)
  new_project one
  check "moves to PostgreSQL" admin use-postgres --yes
  check "and uses it" is "$(docker exec podnest-web printenv PODNEST_DATABASE_URL | cut -d: -f1)" postgres
  check "still signed in, with the data" is "$(projects)" '"name":"one" '
  check "the password still works" is "$(sign_in "$password")" 200
  new_project two
  check "new data is saved" is "$(projects)" '"name":"one" "name":"two" '
  copy=$(basename "$(ls -d /var/lib/podnest/updates/*_sqlite)")
  check "goes back to SQLite" admin back --yes --to "$copy"
  sign_in "$password" >/dev/null
  check "with the data from before" is "$(docker exec podnest-web printenv PODNEST_DATABASE_URL | cut -d: -f1) $(projects)" 'sqlite "name":"one" '
  check "uninstalls" admin uninstall --yes --remove-apps --remove-app-data --remove-podnest-data
}

first_id() { grep -oE "\"id\":\"$1_[^\"]*\"" | head -n 1 | cut -d'"' -f4; }
app_says() { for _ in $(seq "${2:-20}"); do [ "$(app_page)" = "$1" ] && return; sleep 1; done; echo "got: $(app_page)"; call GET "/deploys?service_id=$app"; return 1; }
app_page() { curl -ksS -m 5 --noproxy '*' --resolve "$slug.$apps:443:127.0.0.1" "https://$slug.$apps/" 2>/dev/null; }
sql() { docker exec "$(docker ps -q --filter "label=dev.podnest.service=$database" | head -n 1)" psql -h 127.0.0.1 -U app -d app -tAc "$1"; }
sql_says() { for _ in $(seq 90); do [ "$(sql "$1" 2>/dev/null)" = "$2" ] && return; sleep 1; done; echo "got:"; sql "$1"; return 1; }
back_up() { # service. It waits until the backup is made
  local id
  id=$(call POST /backups "{\"service_id\":\"$1\",\"store_id\":\"$store\"}" | field id)
  for _ in $(seq 120); do call GET "/backups/$id" >"$work/backup"; grep -qE '"state":"(done|failed)"' "$work/backup" && break; sleep 0.5; done
  grep '"state":"done"' "$work/backup" || { cat "$work/backup"; return 1; }
}

lost_server() {
  local environment place key=AKIAIOSFODNN7EXAMPLE secret=wJalrXUtnFEMIK7MDENGbPxRfiCYEXAMPLEKEY
  local options="--domain $domain --apps-domain apps.podnest.test --image $image --tls internal --server-ip 192.0.2.10 --yes"
  echo; echo "== a server that is lost for good"
  # An S3 server that stands for one far away.
  docker run -d --name podnest-test-s3 --network host -e ROOT_ACCESS_KEY=$key -e ROOT_SECRET_KEY=$secret \
    versity/versitygw:v1.12.0 --region eu-test-1 --port :7070 posix /tmp >/dev/null || exit 2
  docker exec podnest-test-s3 mkdir /tmp/copies
  place=http://$(docker network inspect bridge -f '{{(index .IPAM.Config 0).Gateway}}'):7070
  newest "$first"
  # shellcheck disable=SC2086
  check "installs" bash "$root/install/install.sh" $options
  rm -f "$work/cookies"
  code POST /setup "{\"token\":\"$(cat /var/lib/podnest/data/setup-token)\",\"email\":\"ada@example.com\",\"name\":\"Ada\",\"password\":\"$password\"}" >/dev/null
  team=$(call GET /me | grep -oE '"id":"team_[^"]*"' | cut -d'"' -f4)
  new_project one
  check "no recovery file without a backup elsewhere" no admin recovery-file "$work/recovery"
  check "and no empty file is left" test ! -e "$work/recovery"
  store=$(call POST /backup-stores "{\"team_id\":\"$team\",\"kind\":\"s3\",\"name\":\"Far\",\"settings\":{\"url\":\"$place\",\"bucket\":\"copies\",\"region\":\"eu-test-1\",\"access_key\":\"$key\",\"secret_key\":\"$secret\"}}" | tee "$work/store" | field id)
  check "a place for backups is saved" grep -q '^200$' "$work/store"
  check "and a plan for Podnest itself" is "$(code POST /backup-plans "{\"service_id\":\"podnest\",\"store_id\":\"$store\",\"schedule\":\"0 3 * * *\"}")" 200

  # An app that shows a secret env var, and a database with a row in it.
  environment=$(call GET "/environments?project_id=$(call GET /projects | first_id prj)" | first_id env)
  app=$(call POST /services "{\"environment_id\":\"$environment\",\"kind\":\"app\",\"name\":\"Shop\",\"source\":{\"kind\":\"image\",\"repo\":\"caddy:2.11.9-alpine\"},\"settings\":{\"port\":8080,\"start_command\":\"caddy respond --listen :8080 \\\"\$WORD\\\"\"}}" | first_id svc)
  slug=$(call GET "/services/$app" | field slug)
  code POST "/services/$app/env-vars" '{"name":"WORD","value":"open for business"}' >/dev/null
  code POST "/services/$app/deploys" '{}' >/dev/null
  check "an app is live, with a secret env var" app_says "open for business" 120
  database=$(call POST /services "{\"environment_id\":\"$environment\",\"kind\":\"database\",\"name\":\"Orders\",\"database\":{\"engine\":\"postgres\",\"version\":\"17\"}}" | tee "$work/database" | first_id svc)
  check "a database runs" sql_says "select 1" 1
  sql "create table orders as select 'first order' as name" >/dev/null
  check "a backup of the database is made" back_up "$database"
  check "a backup of Podnest is made" back_up podnest
  check "the recovery file is saved" admin recovery-file "$work/recovery"
  new_project "after the backup"
  check "the server is lost" admin uninstall --yes --remove-apps --remove-app-data --remove-podnest-data --remove-backups

  # shellcheck disable=SC2086
  check "a new server gets everything back with one command" bash "$root/install/install.sh" $options --restore "$work/recovery"
  check "without a setup link" test ! -e /var/lib/podnest/data/setup-token
  check "the password from before works" is "$(sign_in "$password")" 200
  check "with the data of the backup" is "$(projects)" '"name":"one" '
  check "the app is live again, with its secret" app_says "open for business" 180
  check "the database has its rows" sql_says "select name from orders" "first order"
  check "the place for backups can be opened" is "$(code POST /backups "{\"service_id\":\"podnest\",\"store_id\":\"$store\"}")" 200
  check "not a second time" no admin restore-server "$work/recovery" --yes
  check "and Podnest still runs" is "$(projects)" '"name":"one" '

  # The disk with the backups moved here from the old server.
  store=$(call POST /backup-stores "{\"team_id\":\"$team\",\"kind\":\"local\",\"name\":\"Here\",\"settings\":{}}" | field id)
  new_project two
  check "a backup in the local folder is made" back_up podnest
  check "the server is lost, but not its backups" admin uninstall --yes --remove-apps --remove-app-data --remove-podnest-data
  sed -E 's/"place": *"s3"/"place":"local"/; s/"settings": *\{[^}]*\}/"settings":{}/' "$work/recovery" >"$work/local"
  # shellcheck disable=SC2086
  check "a new server reads them from there" bash "$root/install/install.sh" $options --restore "$work/local"
  sign_in "$password" >/dev/null
  check "with the newest data" is "$(projects)" '"name":"one" "name":"two" '
  check "uninstalls" admin uninstall --yes --remove-apps --remove-app-data --remove-podnest-data --remove-backups
  docker rm -f -v podnest-test-s3 >/dev/null
}

change_domain() {
  local environment old=$domain
  local domain=$old
  echo; echo "== other domains for Podnest"
  newest "$first"
  check "installs" bash "$root/install/install.sh" --domain $domain --apps-domain apps.podnest.test --image $image --tls internal \
    --server-ip 192.0.2.10 --yes
  rm -f "$work/cookies"
  code POST /setup "{\"token\":\"$(cat /var/lib/podnest/data/setup-token)\",\"email\":\"ada@example.com\",\"name\":\"Ada\",\"password\":\"$password\"}" >/dev/null
  team=$(call GET /me | first_id team)
  new_project one
  environment=$(call GET "/environments?project_id=$(call GET /projects | first_id prj)" | first_id env)
  app=$(call POST /services "{\"environment_id\":\"$environment\",\"kind\":\"app\",\"name\":\"Shop\",\"source\":{\"kind\":\"image\",\"repo\":\"caddy:2.11.9-alpine\"},\"settings\":{\"port\":8080,\"start_command\":\"caddy respond --listen :8080 open\"}}" | first_id svc)
  slug=$(call GET "/services/$app" | field slug)
  code POST "/services/$app/deploys" '{}' >/dev/null
  check "an app is live" app_says open 120
  check "its own domain is added" is "$(code POST "/services/$app/domains" '{"host":"shop.example.com"}')" 200
  check "Podnest does not take that one" no admin change-domain --domain shop.example.com --yes
  check "and says which" grep shop.example.com "$work/out"

  export PODNEST_CERTIFICATE_SECONDS=8
  # Nobody makes real certificates for names that end in .test.
  check "changes nothing without certificates" no admin change-domain --domain podnest.new.test --apps-domain apps.new.test --tls public --yes
  check "and names what is missing" grep "podnest.new.test $slug.apps.new.test" "$work/out"
  check "everything is as it was" is "$(code GET /system/health) $(app_page)" "200 open"
  apps=apps.new.test
  check "Caddy forgets the new names again" no app_says open 1
  apps=apps.podnest.test
  unset PODNEST_CERTIFICATE_SECONDS
  check "changes the domains" admin change-domain --domain podnest.new.test --apps-domain apps.new.test --yes
  domain=podnest.new.test apps=apps.new.test
  check "the dashboard is there, with the account" is "$(sign_in "$password")" 200
  check "and the data" is "$(projects)" '"name":"one" '
  check "the app has its new address" app_says open
  domain=$old
  check "the old address is gone" no is "$(code GET /system/health)" 200

  check "goes back" admin change-domain --back --yes
  apps=apps.podnest.test
  check "to the old dashboard" is "$(sign_in "$password")" 200
  check "and the old address of the app" app_says open
  check "uninstalls" admin uninstall --yes --remove-apps --remove-app-data --remove-podnest-data
}

one_line() {
  local domain=podnest.192-0-2-10.sslip.io
  echo; echo "== one line, without any question"
  newest "$first"
  # This address belongs to nobody, so no real certificate can come.
  check "installs through sh" bash -c "cat '$root/install/install.sh' | PODNEST_CERTIFICATE_SECONDS=8 sh -s -- --image $image --server-ip 192.0.2.10"
  cp "$work/check" "$work/said"; cat "$work/said"
  check "asks for no DNS records" no grep -q "Add these DNS" "$work/said"
  check "opens anyway, and says why the browser warns" grep "change-domain --tls public" "$work/said"
  check "shows where to sign up" grep "Ready: https://$domain/setup?token=" "$work/said"
  check "the dashboard answers there" is "$(code GET /system/health)" 200
  rm -f "$work/cookies"
  check "that link makes the first account" is "$(code POST /setup "{\"token\":\"$(sed -n 's/.*setup?token=//p' "$work/said")\",\"email\":\"ada@example.com\",\"name\":\"Ada\",\"password\":\"$password\"}")" 201
  check "a domain of your own gets real certificates" no admin change-domain --domain podnest.new.test --apps-domain apps.new.test --yes
  check "running it again changes nothing" bash -c "sh '$root/install/install.sh' | grep 'already installed'"
  check "uninstalls" admin uninstall --yes --remove-podnest-data
}

under_150_mb() { # the memory of their own processes, because "docker stats" says 0 on some machines
  local part pid kb sum=0
  : >"$work/memory"
  for part in web engine caddy; do
    kb=0
    for pid in $(docker top "podnest-$part" -eo pid | tail -n +2); do kb=$((kb + $(awk '/^Pss:/ { print $2 }' "/proc/$pid/smaps_rollup"))); done
    echo "$part: $kb kB" | tee -a "$work/memory"
    [ "$kb" -gt 5000 ] || return 1 # nothing that runs is that small, so it was not measured
    sum=$((sum + kb))
  done
  [ "$sum" -lt 153600 ]
}

cleanup() {
  docker rm -f -v podnest-test-registry podnest-test-s3 >/dev/null 2>&1
  docker images --format '{{.Repository}}:{{.Tag}}' | grep "^$registry/" | xargs -r docker rmi -f >/dev/null 2>&1
  rm -rf "$work"
}
trap cleanup EXIT
prepare "$@"
for part in ${1:-sqlite postgres to-postgres lost-server change-domain one-line}; do
  case $part in to-postgres) to_postgres ;; lost-server) lost_server ;; change-domain) change_domain ;; one-line) one_line ;; *) scenario "$part" ;; esac
done
echo; echo "$passed passed, $failed failed"
[ "$failed" = 0 ]
