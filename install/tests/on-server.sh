#!/usr/bin/env bash
# Installs, updates, goes back and uninstalls on THIS machine, with a stand-in image.
# It needs root. It installs Docker if there is none, and at the end removes Podnest and everything the
# test made. It leaves Docker, and touches no folders except Podnest's own.
#
#   export PODNEST_THROWAWAY=yes
#   install/tests/on-server.sh [sqlite|postgres]   # without an argument, both
#   install/tests/on-server.sh to-postgres         # moves an install from SQLite to PostgreSQL
#   install/tests/on-server.sh damaged-database    # puts a copy of the database back
#   install/tests/on-server.sh lost-server         # fills a new install from a recovery file
#   install/tests/on-server.sh change-domain       # gives Podnest other domains, and goes back
#   install/tests/on-server.sh broken-updates      # breaks a step in the middle of updates. "sqlite" or "postgres" after it: only there
#   install/tests/on-server.sh automatic-updates   # updates that nobody asked for
#   install/tests/on-server.sh stopped-sites       # keeps visitors out on purpose, and lets them in again
#   install/tests/on-server.sh ipv6                # reaches a server that has only IPv6, if this machine has IPv6
#   install/tests/on-server.sh ipv6-visitors       # shows apps who comes over IPv6, if this machine has IPv6
#   install/tests/on-server.sh one-address         # leaves the server's other addresses to another web server
#   install/tests/on-server.sh own-authority       # trusts a company's own certificate authority
#   install/tests/on-server.sh before-restart      # cuts an update off half way. Then restart the server
#   install/tests/on-server.sh after-restart       # checks that everything came back, then cleans up
set -uo pipefail
[ "${PODNEST_THROWAWAY:-}" = yes ] || { echo "Set PODNEST_THROWAWAY=yes on a machine you can throw away."; exit 2; }
[ "${1:-}" = after-restart ] || { [ ! -e /opt/podnest ] && [ ! -e /var/lib/podnest ]; } || { echo "Podnest is already here. Refusing."; exit 2; }

here=$(cd "$(dirname "$0")" && pwd)
install=$(dirname "$here")
registry=127.0.0.1:5055
image=$registry/podnest
domain=deploy.podnest.test
work=$(mktemp -d)
passed=0 failed=0
front=127.0.0.1 # where Podnest answers
export PODNEST_HEALTH_SECONDS=30

check() { # check "what should be true" command...
  local what=$1; shift
  if "$@" >"$work/check" 2>&1; then passed=$((passed + 1)); echo "  ok    $what"
  else failed=$((failed + 1)); echo "  FAIL  $what"; sed 's/^/          /' "$work/check" | tail -8; fi
}
no() { ! "$@"; }
is() { [ "$1" = "$2" ] || { echo "got: $1"; echo "expected: $2"; return 1; }; }
admin() { podnest-admin "$@" >"$work/out" 2>&1 </dev/null; }
said() { grep -qE -- "$1" "$work/out" || { cat "$work/out"; return 1; }; }
site() { curl -ksS -m 5 --noproxy "$1" --resolve "$1:443:$front" "https://$1$2"; }
status() { site "$1" "$2" -o /dev/null >/dev/null; curl -ksS -m 5 -o /dev/null -w '%{http_code}' --noproxy "$1" --resolve "$1:443:$front" "https://$1$2"; }
version() { site $domain /api/v1/system/health | sed 's/.*"version": "\(.*\)".*/\1/'; }
notes() { site $domain /test/notes; }
mode() { stat -c %a "$1"; }
id_of() { docker inspect -f '{{.Id}}' "$1"; }

run_dir=/var/lib/podnest/run/engine
ask_for_update() { # version, seconds to wait, "automatic" if nobody asked. What engine does when someone presses "Update" in the dashboard
  rm -f $run_dir/update-status.json
  docker exec podnest-engine sh -c 'printf "%s\n" "$@" >'$run_dir/update-new' && mv '$run_dir/update-new' '$run_dir/update-request sh "$1" ${3:+"$3"} || return 1
  if [ -d /run/systemd/system ]; then
    for _ in $(seq "${2:-120}"); do grep -Eqs 'done|failed' $run_dir/update-status.json && break; sleep 1; done
  else podnest-admin requested-update >/dev/null 2>&1 </dev/null; fi
  docker exec podnest-web cat $run_dir/update-status.json >"$work/out"
}

ask_for_domains() { # the same for "Change the domains". The text is what the request holds
  rm -f $run_dir/domains-status.json
  docker exec podnest-engine sh -c 'printf "$1" >'$run_dir/domains-new' && mv '$run_dir/domains-new' '$run_dir/domains-request sh "$1" || return 1
  if [ -d /run/systemd/system ]; then
    for _ in $(seq 60); do grep -Eqs 'done|failed' $run_dir/domains-status.json && break; sleep 1; done
  else podnest-admin requested-domains >/dev/null 2>&1 </dev/null; fi
  docker exec podnest-web cat $run_dir/domains-status.json >"$work/out"
}

build() { # build version schema break caddy-tag
  docker build -q -f "$here/stand-in/Dockerfile" --build-arg VERSION="$1" --build-arg SCHEMA="$2" --build-arg BREAK="$3" \
    --build-arg CADDY_IMAGE="$registry/caddy:$4" --build-arg POSTGRES_IMAGE="$registry/postgres:17" -t "$image:$1" "$install" >/dev/null &&
    docker push -q "$image:$1" >/dev/null
}
newest() { docker pull -q "$image:$1" >/dev/null && docker tag "$image:$1" "$image:latest" && docker push -q "$image:latest" >/dev/null; }
forget() { docker images -q "$image" | sort -u | xargs -r docker rmi -f >/dev/null; }

clean_server() { # the first try installs Docker, but cannot find the stand-in image yet
  echo "== a server without Docker"
  no install_podnest
  check "installs Docker" docker info
  check "with Compose" docker compose version
  if [ -d /run/systemd/system ]; then check "Docker starts with the server" systemctl is-enabled docker; fi
  check "then says that the image is missing" said "Could not download $image:latest"
  check "and leaves nothing half done" test ! -e /opt/podnest
  if [ "$(awk '/^MemTotal:/ { print int($2 / 1024) }' /proc/meminfo)" -lt 3900 ]; then
    check "a small server has swap" bash -c '[ "$(wc -l </proc/swaps)" -gt 1 ]'
  fi
}

prepare() {
  if [ ! -d "$here/stand-in/wheels" ]; then
    if python3 -m pip --version >/dev/null 2>&1; then
      python3 -m pip download -q --only-binary :all: -d "$here/stand-in/wheels" pg8000 || exit 2
    else
      docker run --rm -v "$here/stand-in:/out" python:3.13-alpine pip download -q --only-binary :all: -d /out/wheels pg8000 || exit 2
    fi
  fi
  docker rm -f podnest-test-registry >/dev/null 2>&1
  docker run -d --name podnest-test-registry -p $registry:5000 registry:2 >/dev/null || exit 2
  for tag in one two; do docker pull -q caddy:2.11.9-alpine >/dev/null; docker tag caddy:2.11.9-alpine $registry/caddy:$tag; docker push -q $registry/caddy:$tag; done >/dev/null
  docker pull -q postgres:17-alpine >/dev/null; docker tag postgres:17-alpine $registry/postgres:17; docker push -q $registry/postgres:17 >/dev/null
  build 0.1.0 1 "" one && build 0.2.0 2 "" one && build 0.3.0 2 crash one && build 0.4.0 2 hang one && build 0.5.0 2 "" two || exit 2
}

install_podnest() {
  bash "$install/install.sh" --domain $domain --apps-domain apps.podnest.test --image $image --tls internal \
    --server-ip 192.0.2.10 --yes "$@" >"$work/out" 2>&1 </dev/null
}

wait_for_dashboard() {
  for _ in $(seq 40); do [ "$(status $domain /api/v1/system/health)" = 200 ] && return; sleep 0.25; done
  docker logs --tail 5 podnest-caddy; return 1
}
hosted_app() { # what engine will do: an app on a network of its own, and a route to it
  docker network create --label dev.podnest.managed=true --subnet 10.211.125.0/26 -o com.docker.network.bridge.name=podnest-x500 podnest-test-env >/dev/null
  docker volume create --label dev.podnest.managed=true podnest-test-files >/dev/null
  # Railpack cannot put a label on the image of an app, so this one has none.
  printf 'FROM caddy:2.11.9-alpine\nRUN touch /built\n' | docker build -q -t podnest-test-app:1 - >/dev/null
  docker volume create --label dev.podnest.part=buildkit podnest-test-cache >/dev/null
  docker run -d --name podnest-test-buildkit --label dev.podnest.part=buildkit -v podnest-test-cache:/cache caddy:2.11.9-alpine sleep 9999 >/dev/null
  docker run -d --name podnest-test-app --label dev.podnest.managed=true --restart unless-stopped --network podnest-test-env \
    -v podnest-test-files:/files podnest-test-app:1 caddy respond --listen :8080 "hello from the app" >/dev/null
  docker network connect podnest-test-env podnest-caddy
  curl -fsS --unix-socket /var/lib/podnest/run/caddy/admin.sock -X POST -H 'Content-Type: application/json' http://localhost/config/apps/http/servers/podnest/routes \
    -d '{"match":[{"host":["app.apps.podnest.test"]}],"handle":[{"handler":"reverse_proxy","upstreams":[{"dial":"podnest-test-app:8080"}]}]}'
}
saml_helper() { # what engine does when SAML is on: a folder next to its socket, shared with another user
  local folder
  folder=$(docker exec podnest-engine sh -c 'd=$(dirname "$PODNEST_ENGINE_SOCKET")/saml; mkdir -p "$d" && chmod 770 "$d" && echo "$d"') || return 1
  docker tag caddy:2.11.9-alpine $image-saml:0.1.0
  docker run -d --name podnest-saml --label dev.podnest.part=saml --user 65532:10001 --network none --read-only --cap-drop ALL \
    --mount "type=bind,source=$folder,target=/run/podnest" $image-saml:0.1.0 sh -c 'echo hello >/run/podnest/answer && sleep 9999' || return 1
  for _ in $(seq 20); do docker exec podnest-web cat "$folder/answer" 2>/dev/null && return; sleep 0.2; done
  return 1
}
cloud_keys() { # stands for the address where a cloud hands out its keys to whoever asks
  docker run -d --name podnest-test-cloud --network host --cap-add NET_ADMIN caddy:2.11.9-alpine \
    sh -c 'ip addr add 169.254.169.254/32 dev lo; exec caddy respond --listen 169.254.169.254:8099 keys' >/dev/null
  for _ in $(seq 20); do [ "$(curl -s -m 2 --noproxy '*' http://169.254.169.254:8099)" = keys ] && return; sleep 0.3; done
  return 1
}
app_gets() { docker exec podnest-test-app wget -qO- -T 2 "$1"; }
app_is_kept_out() { ! app_gets http://169.254.169.254:8099; }
rules() { iptables -t mangle -S | grep -c PODNEST; }
app_answers() { for _ in $(seq 20); do [ "$(site app.apps.podnest.test / 2>/dev/null)" = "hello from the app" ] && return; sleep 0.5; done; site app.apps.podnest.test /; return 1; }
visit() { # keeps visiting the app until the file "visiting" is gone
  : >"$work/visiting"; : >"$work/visits"
  while [ -e "$work/visiting" ]; do site app.apps.podnest.test / >>"$work/visits" 2>&1; echo >>"$work/visits"; sleep 0.05; done
}
all_visits_good() { rm -f "$work/visiting"; wait "$visitor"; echo "$(wc -l <"$work/visits") visits"; [ "$(wc -l <"$work/visits")" -gt 20 ] && ! grep -vx "hello from the app" "$work/visits"; }

scenario() {
  local db=$1 before token name volumes
  volumes=$(docker volume ls -q --filter dangling=true | sort)
  echo; echo "== $db: install"
  newest 0.1.0; forget
  check "installs" install_podnest --database "$db" || true
  check "prints the setup link" said "https://$domain/setup\?token=[0-9a-f]{64}"
  token=$(grep -oE 'token=[0-9a-f]{64}' "$work/out" | head -1)
  check "shows both DNS records" said 'A +\*\.apps\.podnest\.test +192\.0\.2\.10'
  check "says to save the key file" said /var/lib/podnest/data/secret.key
  check "runs the newest version" is "$(version)" 0.1.0
  check "engine can keep backups on the server" docker exec podnest-engine sh -c 'echo precious >/var/lib/podnest/backups/one'
  check "web cannot see them" no docker exec podnest-web ls /var/lib/podnest/backups
  check "nor can other users of the server" is "$(mode /var/lib/podnest/backups)" 700
  check "pins that version instead of 'latest'" grep -qx PODNEST_VERSION=0.1.0 /opt/podnest/.env
  check "web reaches engine over the socket" is "$(site $domain /test/engine)" '"HTTP/1.0 200 OK"'
  check "engine reaches web by the name that apps on other servers need" docker exec podnest-engine python3 -c 'import urllib.request as r; r.urlopen("http://podnest-web.podnest-system_database:3000/api/v1/system/health", timeout=5)'
  check "web has no Docker socket" is "$(docker inspect -f '{{json .Mounts}}' podnest-web | grep -c docker.sock)" 0
  check "web has no extra rights" is "$(docker inspect -f '{{.HostConfig.CapDrop}} {{.HostConfig.ReadonlyRootfs}} {{.HostConfig.SecurityOpt}}' podnest-web)" "[ALL] true [no-new-privileges:true]"
  check "no part that is ours runs as root" is "$(for p in web engine caddy; do docker exec podnest-$p id -u; done | sort -u)" 10001
  check "only engine is in Docker's group" is "$(for p in web caddy engine; do docker exec podnest-$p id -G | tr ' ' '\n' | grep -cx "$(stat -c %g /var/run/docker.sock)"; done | tr -d '\n')" 001
  check "Caddy moves waiting connections to a new config" is "$(docker exec podnest-caddy cat /proc/sys/net/ipv4/tcp_migrate_req)" 1
  check "engine reaches Caddy's admin" docker exec podnest-engine python3 -c 'import os, socket; socket.socket(socket.AF_UNIX).connect(os.environ["PODNEST_CADDY_SOCKET"])'
  check "engine can write to Caddy's /config" docker exec podnest-caddy sh -c 'mkdir -p /config/podnest && touch /config/podnest/x && rm /config/podnest/x'
  check "the key file is private" is "$(stat -c '%a %u' /var/lib/podnest/data/secret.key)" "600 10001"
  check "web cannot see certificates or update copies" no docker exec podnest-web ls /var/lib/podnest/caddy /var/lib/podnest/updates
  check "only Caddy is reachable from outside" is "$(docker ps -q --filter name=^podnest-web$ --filter name=^podnest-engine$ --filter name=^podnest-postgres$ | xargs docker inspect -f '{{range $p, $b := .NetworkSettings.Ports}}{{range $b}}{{.HostPort}}{{end}}{{end}}' | tr -d '\n')" ""
  check "Caddy's admin is not on a port" no docker exec podnest-caddy wget -qO- -T 2 http://127.0.0.1:2019/config/
  check "settings are private" is "$(mode /opt/podnest/.env) $(mode /var/lib/podnest) $(mode /var/lib/podnest/run/engine) $(mode /var/lib/podnest/run/caddy)" "600 700 700 700"
  check "the setup link works once" is "$(status $domain "/setup?token=wrong") $(site $domain "/setup?$token") $(status $domain "/setup?$token")" "403 {} 403"
  before=$(id_of podnest-web)
  install_podnest --database "$db"
  check "installing again changes nothing" is "$(id_of podnest-web)" "$before"
  check "and says how to update" said "podnest-admin update"
  site $domain "/test/add?note=first" >/dev/null
  hosted_app
  check "a hosted app answers" app_answers
  check "the cloud's keys are there" cloud_keys
  iptables -t mangle -I FORWARD -j ACCEPT; iptables -t mangle -I INPUT -j ACCEPT
  check "an app could get them without the rules" is "$(app_gets http://169.254.169.254:8099)" keys
  iptables -t mangle -D FORWARD -j ACCEPT; iptables -t mangle -D INPUT -j ACCEPT
  check "but not with them" app_is_kept_out
  # podnest-size is only there where the network takes smaller packets. It says so, and keeps nobody out.
  check "the rules never touch other visitors of the server, such as SSH" is "$(iptables -t mangle -S | grep -E '^-A (INPUT|FORWARD|PREROUTING)' | grep -v -- '--comment podnest-size ' | grep -vc -- '-i podnest-+ ')" 0
  if [ -d /run/systemd/system ]; then
    check "the rules come back after a restart" systemctl is-enabled podnest-firewall.service podnest-firewall.path podnest-firewall.timer
    check "it watches for a full disk" systemctl is-enabled podnest-room-boot.service podnest-room.timer
    iptables -t mangle -F; systemctl start podnest-firewall.service
    check "or when another program removes them" app_is_kept_out
  fi
  # A full disk or a power cut left half of the config that Caddy saved.
  saved=/var/lib/podnest/caddy/config/caddy/autosave.json
  docker kill podnest-caddy >/dev/null; cp "$saved" "$work/saved"; truncate -s 100 "$saved"; docker start podnest-caddy >/dev/null
  check "Caddy starts without its saved config if that is damaged" wait_for_dashboard
  # The stand-in for engine does not bring the app's route back.
  docker kill podnest-caddy >/dev/null; cat "$work/saved" >"$saved"; docker start podnest-caddy >/dev/null
  check "and with it if it is whole" app_answers
  before=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}' podnest-web)
  check "web publishes no port on the server" is "$(docker inspect -f '{{json .HostConfig.PortBindings}}' podnest-web)" "{}"
  check "a hosted app cannot open web's port" no docker exec podnest-test-app sh -c "for ip in $before 172.17.0.1; do wget -qO- -T 2 http://\$ip:3000/api/v1/system/health && exit 0; done; exit 1"

  check "web can read what the SAML helper offers" saml_helper

  echo "== $db: update"
  newest 0.2.0; before=$(id_of podnest-caddy)
  visit & visitor=$!
  check "updates" admin update
  check "hosted sites miss no visit" all_visits_good
  check "runs the new version" is "$(version)" 0.2.0
  check "keeps the data" is "$(notes)" '["first"]'
  check "leaves the SAML helper to engine" is "$(docker inspect -f '{{.State.Running}}' podnest-saml)" true
  check "does not touch Caddy" is "$(id_of podnest-caddy)" "$before"
  admin update; check "a second update has nothing to do" said "already"
  check "refuses to 'update' to an older version" no admin update --version 0.1.0

  echo "== $db: go back"
  site $domain "/test/add?note=second" >/dev/null
  check "asks first, and does nothing without an answer" no admin back
  check "still on the new version" is "$(version)" 0.2.0
  check "goes back" admin back --yes
  check "runs the old version" is "$(version)" 0.1.0
  check "apps are still kept out" app_is_kept_out
  check "with the data from before the update" is "$(notes)" '["first"]'
  check "a hosted app still answers" app_answers
  check "nothing older to go back to" no admin back --yes
  undone=$(basename /var/lib/podnest/updates/*_undone)
  ask_for_update 0.2.0
  check "an update from the dashboard says it is done" said '"state":"done","version":"0\.2\.0","tried":"0\.2\.0"'
  check "and really moved to the new version, with the data" is "$(version) $(notes)" '0.2.0 ["first"]'
  if [ -d /run/systemd/system ]; then
    check "systemd still waits for the next request" systemctl is-active podnest-update.path
    check "and the update ended well there too" is "$(systemctl show -p Result --value podnest-update.service)" success
  fi
  check "going back can be undone" admin back --yes --to "$undone"
  check "with the newer data" is "$(version) $(notes)" '0.2.0 ["first", "second"]'

  echo "== $db: updates from the dashboard, and terminal commands"
  check "web cannot ask for an update by itself" no docker exec podnest-web sh -c "echo latest >$run_dir/update-request"
  check "engine can" ask_for_update latest
  check "the answer is valid JSON" bash -c "docker exec -i podnest-web python3 -m json.tool <$work/out"
  check "and says it is done" said '"state":"done","version":"0\.2\.0"'
  check "the request is gone" test ! -e $run_dir/update-request
  ask_for_update 'x"; touch /tmp/podnest-bad; "'
  check "refuses a request that is not a version" said '"state":"failed","version":"0\.2\.0","tried":"".*not a version'
  check "without running it" test ! -e /tmp/podnest-bad
  for _ in $(seq 8); do ask_for_update 'not a version' 5 2>/dev/null; done
  check "still listens after many requests at once" said '"state":"failed".*not a version'
  ask_for_update 0.3.0
  check "a failed update says so" said '"state":"failed","version":"0\.2\.0","tried":"0\.3\.0".*update to 0\.3\.0 failed'
  ask_for_update 9.9.9
  check "a failed download names no version" said '"state":"failed","version":"0\.2\.0","tried":"".*Could not download'
  check "engine has a parent for lost processes" docker exec podnest-engine sh -c 'grep -aq init /proc/1/cmdline'
  check "passes a command on" is "$(echo hello | podnest-admin reset-password 'a b@example.com' --yes 2>&1)" 'admin ["reset-password", "a b@example.com", "--yes"] stdin: hello'
  docker stop -t 0 podnest-web >/dev/null
  check "opens the dashboard again" is "$(podnest-admin open-dashboard 2>/dev/null </dev/null | tr -d '\n')" 'admin ["open-dashboard"] stdin: '
  check "switches a lost tunnel off" is "$(podnest-admin tunnel-off 2>/dev/null </dev/null | tr -d '\n')" 'admin ["tunnel-off"] stdin: '
  check "also while web is stopped" is "$(podnest-admin change-email a b 2>/dev/null </dev/null | tr -d '\n')" 'admin ["change-email", "a", "b"] stdin: '
  check "nothing is left of that" is "$(docker ps -aq --filter label=com.docker.compose.oneoff=True)" ""
  docker start podnest-web >/dev/null; for _ in $(seq 20); do version >/dev/null 2>&1 && break; sleep 0.3; done

  echo "== $db: updates that fail"
  newest 0.3.0
  SECONDS=0
  check "a version that crashes is reported" no admin update
  check "without waiting for the whole time limit" test $SECONDS -lt 18
  check "with its own words" said "broken on purpose"
  check "and the old one is back with its data" is "$(version) $(notes)" '0.2.0 ["first", "second"]'
  newest 0.4.0
  PODNEST_HEALTH_SECONDS=12 podnest-admin update >/dev/null 2>&1 </dev/null & local update=$!
  for _ in $(seq 80); do docker inspect -f '{{.Config.Image}} {{.State.Running}}' podnest-web 2>/dev/null | grep '0.4.0 true' >/dev/null && break; sleep 0.25; done
  kill -9 $update; wait $update 2>/dev/null
  check "an update cut off half way is noticed" test -s /var/lib/podnest/updates/in-progress
  echo '{"state":"running","version":"0.4.0","message":"","at":1}' >$run_dir/update-status.json
  check "and repaired" admin recover
  check "the dashboard hears about it" grep '"state":"failed","version":"0.2.0","tried":"0.4.0"' $run_dir/update-status.json
  check "to the version and data from before" is "$(version) $(notes)" '0.2.0 ["first", "second"]'
  # Compose makes the new container under such a name first, and a killed update can leave it.
  docker inspect -f '{{range $name, $value := .Config.Labels}}{{$name}}={{$value}}{{println}}{{end}}' podnest-web >"$work/labels"
  docker create --name 0123456789ab_podnest-web --label-file "$work/labels" "$(docker inspect -f '{{.Config.Image}}' podnest-web)" >/dev/null
  docker stop -t 0 podnest-web podnest-engine >/dev/null; mkdir /var/lib/podnest/updates/half
  echo "copying half" >/var/lib/podnest/updates/in-progress
  check "an update cut off while copying is repaired" admin recover
  check "and a half made container is gone" is "$(docker ps -aq --filter name=_podnest-)" ""
  check "without using the half copy" is "$(version) $(notes) $(ls -d /var/lib/podnest/updates/half 2>/dev/null)" '0.2.0 ["first", "second"] '
  docker stop podnest-test-registry >/dev/null
  check "no internet: the update fails before stopping anything" no admin update
  check "and Podnest still runs" is "$(version)" 0.2.0
  docker start podnest-test-registry >/dev/null; sleep 1

  echo "== $db: Caddy"
  newest 0.5.0; before=$(id_of podnest-caddy)
  check "an update that wants a newer Caddy leaves the old one" admin update
  check "and says so" said "with-caddy"
  check "Caddy was not replaced" is "$(id_of podnest-caddy)" "$before"
  check "needs a yes to replace Caddy" no admin update --with-caddy
  check "replaces Caddy when asked" admin update --with-caddy --yes
  check "with the new one" is "$(docker inspect -f '{{.Config.Image}}' podnest-caddy)" "$registry/caddy:two"
  check "a hosted app answers again without engine's help" app_answers
  # A new version can also start the same Caddy in another way.
  before=$(id_of podnest-caddy)
  sed -i 's/stop_grace_period: 35s/stop_grace_period: 36s/' /opt/podnest/compose.yml
  check "an update that starts Caddy in another way leaves it alone too" admin update
  check "and says that too" said "with-caddy"
  check "Caddy still runs as before" is "$(id_of podnest-caddy)" "$before"
  check "starts it in the new way when asked" admin update --with-caddy --yes
  check "really" no is "$(id_of podnest-caddy)" "$before"
  check "a hosted app answers after that" app_answers
  admin update
  check "then there is nothing left to do" no said "with-caddy"
  check "keeps at most three update copies" test "$(ls -d /var/lib/podnest/updates/*_update | wc -l)" -le 3

  echo "== $db: damaged settings"
  # A docker that cannot remove anything, so this is safe on every server even if the check is broken.
  mkdir -p "$work/guard"
  printf '#!/bin/bash\ncase "$*" in *rm*|*down*|*stop*|*kill*|*prune*) echo "$*" >>%q; exit 1 ;; esac\nexec %q "$@"\n' "$work/removals" "$(command -v docker)" >"$work/guard/docker"
  chmod +x "$work/guard/docker"
  cp -p /opt/podnest/.env "$work/env"
  for name in PODNEST_IMAGE PODNEST_VERSION PODNEST_CADDY_IMAGE PODNEST_APPS_DOMAIN PODNEST_DATABASE_URL PODNEST_DOCKER_GROUP; do
    : >"$work/removals"
    sed -i "/^$name=/d" /opt/podnest/.env
    check "uninstall stops when $name is missing" no env PATH="$work/guard:$PATH" podnest-admin uninstall --yes --remove-apps
    env PATH="$work/guard:$PATH" podnest-admin uninstall --yes >"$work/out" 2>&1 </dev/null
    check "and names it" said "$name"
    check "and removes nothing" is "$(cat "$work/removals")$(ls /opt/podnest/podnest-admin)" /opt/podnest/podnest-admin
    cp -p "$work/env" /opt/podnest/.env
  done
  sed -i 's/^PODNEST_IMAGE=.*/PODNEST_IMAGE=*/' /opt/podnest/.env
  check "uninstall stops when PODNEST_IMAGE is a pattern" no env PATH="$work/guard:$PATH" podnest-admin uninstall --yes
  cp -p "$work/env" /opt/podnest/.env

  sed -i 's/^PODNEST_DATABASE=.*/PODNEST_DATABASE=mysql/' /opt/podnest/.env
  check "stops when the kind of database is unknown" no env PATH="$work/guard:$PATH" podnest-admin uninstall --yes
  cp -p "$work/env" /opt/podnest/.env
  sed -i '/^PODNEST_IMAGE=/d' /opt/podnest/.env
  ask_for_update latest
  check "a request from the dashboard still gets an answer" said '"state":"failed".*PODNEST_IMAGE is missing'
  check "and does not stay" test ! -e $run_dir/update-request
  cp -p "$work/env" /opt/podnest/.env

  echo "== $db: uninstall"
  # Other people's containers, in Compose projects with names like ours.
  for name in podnest podnest-system; do
    docker run -d --name "shop-of-$name" --label com.docker.compose.project=$name --label com.docker.compose.service=shop caddy:2.11.9-alpine sleep 9999 >/dev/null
  done
  # A volume of an app that another program uses too.
  docker volume create --label dev.podnest.managed=true other-test-files >/dev/null
  docker run -d --name other-test-program -v other-test-files:/files caddy:2.11.9-alpine sleep 9999 >/dev/null
  # An update that was cut off, and never repaired.
  echo "switching $(basename "$(ls -d /var/lib/podnest/updates/*_update | tail -n 1)")" >/var/lib/podnest/updates/in-progress
  docker tag $registry/caddy:one podnest-test-other:1
  docker tag "$image:0.5.0" podnest-test-other:2
  # A list of addresses for a database, as engine leaves it.
  mkdir -p /etc/podnest-databases
  echo "table inet podnest_databases { }" >/etc/podnest-databases/ports.nft
  printf '[Service]\nType=oneshot\nExecStart=/bin/true\n[Install]\nWantedBy=sysinit.target\n' >/etc/systemd/system/podnest-databases.service
  ! command -v nft >/dev/null || nft -f /etc/podnest-databases/ports.nft
  check "asks first, and does nothing without an answer" no admin uninstall
  check "still there" is "$(version)" 0.5.0
  check "uninstalls" admin uninstall --yes
  check "Podnest is gone" is "$(docker ps -aq --filter name=^podnest-web$ --filter name=^podnest-engine$ --filter name=^podnest-caddy$ --filter name=^podnest-postgres$)$(ls -d /opt/podnest /usr/local/bin/podnest-admin 2>/dev/null)$(docker images -q $image)" ""
  check "the hosted app still runs" is "$(docker inspect -f '{{.State.Running}}' podnest-test-app)" true
  check "and is still kept out of the private network" app_is_kept_out
  check "it says that the rules stay" said "podnest-firewall remove"
  check "and that the lists of databases stay" said "nft delete table inet podnest_databases"
  check "they do" test -e /etc/podnest-databases/ports.nft
  check "they can be removed for good" /usr/local/lib/podnest/podnest-firewall remove
  check "without a timer that puts them back" is "$(rules)$(ls /etc/systemd/system/podnest-firewall.* 2>/dev/null)" 0
  check "BuildKit and its cache are gone" is "$(docker ps -aq --filter label=dev.podnest.part)$(docker volume ls -q --filter label=dev.podnest.part)" ""
  check "it says that data was kept, and where" said "/var/lib/podnest"
  check "no note of a cut off update is left" test ! -e /var/lib/podnest/updates/in-progress
  echo "switching something" >/var/lib/podnest/updates/in-progress
  check "refuses to install on top of such a note" no install_podnest
  check "and explains it" said "update was cut off"
  rm /var/lib/podnest/updates/in-progress
  check "installs again on the kept data" install_podnest
  check "with everything still there" is "$(version) $(notes)" '0.5.0 ["first", "second"]'
  check "and no new setup link" no said "setup\?token"
  site $domain "/test/add?note=third" >/dev/null; admin recover
  check "a repair later does not bring old data back" is "$(version) $(notes)" '0.5.0 ["first", "second", "third"]'
  check "removes everything when told to" admin uninstall --yes --remove-apps --remove-app-data --remove-podnest-data
  check "except backups, and says so" said "backups are kept in /var/lib/podnest/backups"
  check "they are still there, and nothing else is" is "$(cat /var/lib/podnest/backups/one) $(ls -A /var/lib/podnest)" "precious backups"
  rm /var/lib/podnest/backups/one; rmdir /var/lib/podnest/backups /var/lib/podnest
  check "the firewall rules are gone" is "$(rules)" 0
  check "the lists of databases too" is "$(ls -d /etc/podnest-databases /etc/systemd/system/podnest-databases.service 2>/dev/null)$(nft list tables 2>/dev/null | grep podnest_databases)" ""
  check "says which volume another program still uses" said "other-test-files"
  check "containers of other Compose projects still run" is "$(docker ps -q --filter name=^shop-of-podnest --filter name=^other-test-program | wc -l)" 3
  docker rm -f shop-of-podnest shop-of-podnest-system other-test-program >/dev/null; docker volume rm other-test-files >/dev/null
  check "images of other programs stay" is "$(docker images -q podnest-test-other | wc -l)" 2
  docker rmi podnest-test-other:1 podnest-test-other:2 >/dev/null
  check "no unnamed volume is left" is "$(docker volume ls -q --filter dangling=true | sort)" "$volumes"
  check "no image of ours is left" is "$(docker images -q $image-saml)" ""
  check "the images of apps are gone" is "$(docker images -q podnest-test-app)" ""
  if [ -d /run/systemd/system ]; then
    check "systemd has forgotten Podnest" is "$(systemctl list-units --all --plain --no-legend 'podnest-*')" ""
  fi
  check "nothing is left" is "$(docker ps -aq --filter label=dev.podnest.managed)$(docker volume ls -q --filter name=podnest)$(docker network ls -q --filter name=podnest)$(ls -d /opt/podnest /var/lib/podnest /swapfile.podnest /etc/systemd/system/podnest-*.* /usr/local/lib/podnest 2>/dev/null)" ""
}

cleanup() {
  rm -f "$work/visiting"
  docker rm -fv shop-of-podnest shop-of-podnest-system other-test-program >/dev/null 2>&1
  docker volume rm other-test-files >/dev/null 2>&1
  docker rm -fv podnest-test-registry podnest-test-app podnest-test-buildkit podnest-saml podnest-test-cloud podnest-test-port >/dev/null 2>&1
  ip addr del 169.254.169.254/32 dev lo 2>/dev/null
  no_far_server
  docker images --format '{{.Repository}}:{{.Tag}}' | grep "^$registry/" | xargs -r docker rmi -f >/dev/null 2>&1
  docker volume rm podnest-test-cache >/dev/null 2>&1
  docker rmi podnest-test-app:1 >/dev/null 2>&1
  rm -rf "$work"
}
remove_all() {
  check "removes everything" admin uninstall --yes --remove-apps --remove-app-data --remove-podnest-data --remove-backups
  check "backups too, when told to" test ! -e /var/lib/podnest
}

uses() { docker exec podnest-web printenv PODNEST_DATABASE_URL | cut -d: -f1; }
to_postgres() {
  local sqlite undone
  echo "== from SQLite to PostgreSQL"
  newest 0.1.0; forget
  check "installs with SQLite" install_podnest
  site $domain "/test/add?note=first" >/dev/null
  newest 0.2.0; admin update
  hosted_app; check "a hosted app answers" app_answers
  check "asks first" no admin use-postgres
  check "and stays on SQLite without an answer" is "$(uses)" sqlite

  site $domain "/test/add?note=unlucky" >/dev/null
  check "a copy that fails is reported" no admin use-postgres --yes
  check "in its own words" said "fails on purpose"
  check "and SQLite is back, with its data" is "$(uses) $(notes)" 'sqlite ["first", "unlucky"]'
  check "and PostgreSQL does not run" is "$(docker ps -q --filter name=^podnest-postgres$)" ""
  site $domain "/test/remove?note=unlucky" >/dev/null

  visit & visitor=$!
  check "moves to PostgreSQL after that" admin use-postgres --yes
  check "hosted sites miss no visit" all_visits_good
  sqlite=$(basename "$(ls -d /var/lib/podnest/updates/*_sqlite | tail -n 1)")
  check "says how to return" said "back --to $sqlite"
  check "with the data" is "$(uses) $(notes)" 'postgres ["first"]'
  check "the password is not shown" no grep "$(sed -n 's/^PODNEST_POSTGRES_PASSWORD=//p' /opt/podnest/.env)" "$work/out"
  check "a second time there is nothing to do" admin use-postgres --yes
  check "and it says so" said already

  echo "switching $sqlite" >/var/lib/podnest/updates/in-progress
  check "a move that was cut off is repaired" admin recover
  check "back to SQLite" is "$(uses) $(notes)" 'sqlite ["first"]'
  check "can move again" admin use-postgres --yes
  site $domain "/test/add?note=second" >/dev/null

  check "goes back to a version that still used SQLite" admin back --yes
  check "with its database" is "$(version) $(uses) $(notes)" '0.1.0 sqlite ["first"]'
  undone=$(basename /var/lib/podnest/updates/*_undone)
  check "and forward again" admin back --yes --to "$undone"
  check "to PostgreSQL" is "$(version) $(uses) $(notes)" '0.2.0 postgres ["first", "second"]'
  check "a hosted app still answers" app_answers
  docker run -d --name other-test-program --network podnest caddy:2.11.9-alpine sleep 9999 >/dev/null
  remove_all
  check "names our network when another program still uses it" said "Kept.* podnest( |$)"
  docker rm -f other-test-program >/dev/null; docker network rm podnest >/dev/null
}

damage() { # as a broken disk does
  docker stop -t 0 podnest-web podnest-engine >/dev/null
  rm -f "$own/podnest.db-wal" "$own/podnest.db-shm"
  printf 'broken%.0s' $(seq 2000) >"$own/podnest.db"
  docker start podnest-web podnest-engine >/dev/null
}
damaged_database() {
  local own=/var/lib/podnest/data before
  echo "== a damaged database"
  newest 0.2.0; forget
  check "installs" install_podnest
  hosted_app; check "a hosted app answers" app_answers
  check "says when there is no copy" no admin restore-database --yes
  check "and that nothing changed" said "Nothing was changed"
  site $domain "/test/add?note=first" >/dev/null
  mkdir -p $own/copies
  # The real engine makes these.
  docker exec podnest-web python3 -c "import sqlite3; sqlite3.connect('$own/podnest.db').execute('VACUUM INTO \'$own/good.db\'')"
  mv $own/good.db $own/copies/podnest-20260101T000000Z_0.2.0.db
  echo broken >$own/copies/podnest-20260102T000000Z_0.2.0.db
  echo newer >$own/copies/podnest-20260103T000000Z_0.9.0.db
  site $domain "/test/add?note=second" >/dev/null

  visit & visitor=$!
  damage; before=$(cksum <$own/podnest.db)
  check "asks first, and does nothing without an answer" no admin restore-database
  check "the damaged file is still there" is "$(cksum <$own/podnest.db)" "$before"
  check "puts a copy back" admin restore-database --yes
  check "not one from a newer version" no said "0.9.0"
  check "tries an older one if the newest is broken too" said "Trying .*20260101"
  check "with the data of the copy" is "$(notes)" '["first"]'
  check "keeps the damaged file" is "$(cksum <"$(ls $own/damaged-*/podnest.db)")" "$before"
  check "hosted sites miss no visit" all_visits_good

  damage; rm $own/copies/*0101T*
  check "says when no copy works" no admin restore-database --yes
  check "and leaves everything as it was" is "$(cksum <$own/podnest.db) $(ls -d $own/damaged-* | wc -l)" "$before 1"
  remove_all
}

of_now() { sed -n 's/^PODNEST_\(DASHBOARD_DOMAIN\|APPS_DOMAIN\|TLS\)=//p' /opt/podnest/.env | sort | tr '\n' ' '; }
of_web() { docker exec podnest-web printenv PODNEST_DASHBOARD_DOMAIN PODNEST_APPS_DOMAIN PODNEST_TLS | sort | tr '\n' ' '; }
change_domain() {
  local old="apps.podnest.test deploy.podnest.test internal " new="apps.new.test internal new.test " caddy before text
  export PODNEST_CERTIFICATE_SECONDS=1
  echo "== other domains for Podnest"
  newest 0.2.0; forget
  check "installs" install_podnest
  site $domain "/test/add?note=first" >/dev/null
  hosted_app; caddy=$(id_of podnest-caddy)
  check "installing again names the command" install_podnest
  check "really" said "podnest-admin change-domain"
  check "needs a domain" no admin change-domain --yes
  check "refuses what is no domain" no admin change-domain --domain 'new.test|x' --yes
  check "keeps the dashboard out of the apps domain" no admin change-domain --domain deploy.apps.podnest.test --yes
  check "refuses the domain of an app" no admin change-domain --domain taken.new.test --yes
  check "in the program's own words" said "already uses taken.new.test"
  check "has nothing to go back to" no admin change-domain --back --yes
  check "asks first" no admin change-domain --domain new.test
  check "and warns about missing DNS" said "new.test has no DNS record"
  check "nothing was changed by all that" is "$(of_now)$(of_web)" "$old$old"
  check "nothing to do for the same ones" admin change-domain --domain $domain --yes
  # The stand-in of engine does not tell Caddy, so the new address cannot answer here.
  check "says when the new address does not answer" no admin change-domain --domain https://New.test/ --apps-domain '*.apps.new.test' --without-certificates --yes
  check "and how to go back" said "change-domain --back"
  check "the old sessions end all the same" grep sign-everybody-out /var/lib/podnest/data/asked
  check "Podnest uses the new ones" is "$(of_now)$(of_web)" "$new$new"
  check "the settings stay secret" is "$(mode /opt/podnest/.env)" 600
  check "a hosted app still answers" app_answers
  check "Caddy was not replaced" is "$(id_of podnest-caddy)" "$caddy"
  check "goes back" admin change-domain --back --yes
  check "to the old ones, with the data" is "$(of_now)$(of_web)$(notes)" "$old$old"'["first"]'

  echo "== other domains, asked for in the dashboard"
  before=$(id_of podnest-web)
  check "web cannot ask by itself" no docker exec podnest-web sh -c "echo x >$run_dir/domains-request"
  for text in 'new.test' 'new.test\nx y\n' '$(touch /tmp/podnest-bad)\napps.new.test\n' '-new.test\napps.new.test\n' '\n'; do
    ask_for_domains "$text"
    check "refuses the request \"$text\"" said '"state":"failed".*does not hold two domains'
  done
  check "without running it" test ! -e /tmp/podnest-bad
  echo 'secret.test' >"$work/secret"; rm -f $run_dir/domains-status.json; ln -s "$work/secret" $run_dir/domains-request
  if [ -d /run/systemd/system ]; then sleep 3; else podnest-admin requested-domains >/dev/null 2>&1 </dev/null; fi
  check "never reads through a link" no grep secret $run_dir/domains-status.json
  check "and no request stays" test ! -L $run_dir/domains-request
  ask_for_domains 'taken.new.test\napps.new.test\n'
  check "refuses the domain of an app" said '"state":"failed","version":"0\.2\.0","tried":"taken.new.test".*Nothing was changed'
  flock /opt/podnest/.lock sleep 4 & sleep 0.5
  ask_for_domains 'new.test\napps.new.test\n'; wait $!
  check "says when an update runs" said '"state":"failed".*still running'
  check "Podnest was not touched by all that" is "$(of_now)$(id_of podnest-web)" "$old$before"
  # The stand-in of engine does not tell Caddy, so the new address leads nowhere in the end.
  export PODNEST_CERTIFICATE_SECONDS=15
  sed -i 's/PODNEST_CERTIFICATE_SECONDS:-120/PODNEST_CERTIFICATE_SECONDS:-15/' /opt/podnest/podnest-admin # systemd does not see ours
  rm -f /var/lib/podnest/data/asked
  ask_for_domains 'new.test\napps.new.test\n'
  check "goes back by itself if the new address does not answer" said '"state":"failed".*so the old domains are back'
  check "without signing anybody out" no grep sign-everybody-out /var/lib/podnest/data/asked
  check "with the certificates' setting and the data" is "$(of_now)$(of_web)$(notes)" "$old$old"'["first"]'
  check "a hosted app still answers after that" app_answers
  curl -fsS --unix-socket /var/lib/podnest/run/caddy/admin.sock -X POST -H 'Content-Type: application/json' http://localhost/config/apps/http/servers/podnest/routes \
    -d '{"match":[{"host":["new.test"]}],"handle":[{"handler":"reverse_proxy","upstreams":[{"dial":"podnest-web.podnest:3000"}]}]}'
  rm -f /var/lib/podnest/data/asked
  ask_for_domains 'new.test\napps.new.test\n'
  check "moves when it does" said '"state":"done","version":"0\.2\.0","tried":"new.test".*https://new.test'
  check "really" is "$(of_now)$(of_web)" "$new$new"
  check "keeps the old name from apps, then signs everybody out" is "$(cat /var/lib/podnest/data/asked)" "remember-address $domain
sign-everybody-out"
  check "the answer is valid JSON" bash -c "docker exec -i podnest-web python3 -m json.tool <$work/out"
  check "goes back on the server" admin change-domain --back --yes
  # With a tunnel, Caddy listens on no port for HTTPS, and nothing on this server can ask for the new address.
  curl -fsS --unix-socket /var/lib/podnest/run/caddy/admin.sock -X PUT -H 'Content-Type: application/json' \
    http://localhost/config/apps/http/servers/main -d '{"listen":[":8081"]}' || true
  ask_for_domains 'new.test\napps.new.test\n'
  check "names the command behind a tunnel" said '"state":"failed".*podnest-admin change-domain --domain new.test'
  check "changes them behind a tunnel too" admin change-domain --domain new.test --apps-domain apps.new.test --yes
  check "without advice that would break the tunnel" no said "type A"
  check "and says so" said "through the tunnel"
  admin change-domain --domain new-er.test --apps-domain apps.new.test --yes; rm -f /var/lib/podnest/data/asked
  check "moves to a name that differs in one dot" admin change-domain --domain new.er.test --apps-domain apps.new.test --yes
  check "and signs everybody out then too" grep sign-everybody-out /var/lib/podnest/data/asked
  remove_all
}

lost_server() {
  local file=$work/recovery
  echo "== a server that is lost for good"
  newest 0.2.0; forget
  check "installs" install_podnest
  check "prints the recovery file" admin recovery-file
  check "with its text only" said "^recovery"
  check "or saves it" admin recovery-file "$file"
  check "for root only" is "$(mode "$file") $(grep -c '^recovery' "$file")" "600 1"
  check "never over another file" no admin recovery-file "$file"
  ln -s "$work/elsewhere" "$work/link"
  check "nor through a link" no admin recovery-file "$work/link"
  check "really not" test ! -e "$work/elsewhere"
  check "not while another command works on Podnest" no flock /opt/podnest/.lock podnest-admin recovery-file "$work/busy"
  check "and leaves no file then" test ! -e "$work/busy"
  echo "switching nothing" >/var/lib/podnest/updates/in-progress
  check "not after an update that was cut off" no admin recovery-file "$work/busy"
  check "but says what to do" said "podnest-admin recover"
  rm -f /var/lib/podnest/updates/in-progress
  echo nonsense >"$work/wrong"
  check "a wrong file is refused" no admin restore-server "$work/wrong" --yes
  check "with the program's own words, and nothing changed" said "not a recovery file"
  check "Podnest runs again" is "$(version) $(notes)" '0.2.0 []'
  check "asks first" no admin restore-server "$file"
  check "fills the empty Podnest" admin restore-server "$file" --yes
  check "says to delete the recovery file here" said "delete $file"
  check "with the data" is "$(notes)" '["restored"]'
  check "not a second time" no admin restore-server "$file" --yes
  remove_all
  check "refuses a missing file before it installs anything" no install_podnest --restore /nowhere
  check "really" test ! -e /opt/podnest
  check "refuses PostgreSQL there" no install_podnest --restore "$file" --database postgres
  check "installs and restores with one command" install_podnest --restore "$file"
  check "shows no setup link" no said "setup\?token"
  check "with the data" is "$(notes)" '["restored"]'
  remove_all
}

# A server on a cable of its own that has only IPv6, and the router that is there too. The cable must not be
# called podnest-something, because Podnest's firewall closes those.
far_server() {
  ip netns add podnest-far && ip link add far-test0 type veth peer name far-test1 netns podnest-far &&
    sysctl -qw net.ipv6.conf.far-test0.accept_ra=1 &&
    ip link set far-test0 up && ip -n podnest-far link set far-test1 up && ip -n podnest-far link set lo up &&
    ip -n podnest-far addr add 2001:db8:7::2/64 dev far-test1 nodad || return 1
  ip netns exec podnest-far python3 -m http.server --bind 2001:db8:7::2 8022 >/dev/null 2>&1 &
  sleep 2 # until the cable has its own addresses
  router_speaks
}
router_speaks() { # says: the way to the internet leads through me, for 1800 seconds
  ip netns exec podnest-far python3 -c '
import socket, struct
s = socket.socket(socket.AF_INET6, socket.SOCK_RAW, socket.IPPROTO_ICMPV6)
s.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_MULTICAST_HOPS, 255)
s.sendto(struct.pack("!BBHBBHII", 134, 0, 0, 64, 0, 1800, 0, 0), ("ff02::1", 0, 0, socket.if_nametoindex("far-test1")))'
  sleep 1
}
way_out() { ip -6 route show default dev far-test0 | grep -q .; }
engine_reaches_far() { docker exec podnest-engine python3 -c 'import urllib.request as r; r.urlopen("http://[2001:db8:7::2]:8022/", timeout=5)'; }
has_network6() { docker network inspect -f '{{.EnableIPv6}}' podnest-system_engine; }
full_disk_keeps_settings() ( # no file can grow here, as on a full disk
  app=$work/full; mkdir -p "$app"; echo PODNEST_A=1 >"$app/.env"
  eval "$(sed -n '/^save_setting()/,/^}/p' /opt/podnest/podnest-admin)"
  save_setting PODNEST_B 2 && is "$(tr '\n' ' ' <"$app/.env")" "PODNEST_A=1 PODNEST_B=2 " || return 1
  trap '' XFSZ; ulimit -f 0
  if save_setting PODNEST_B 3 2>/dev/null; then return 1; fi
  [ "$(tr '\n' ' ' <"$app/.env")" = "PODNEST_A=1 PODNEST_B=2 " ] && [ ! -e "$app/.env.new" ]
)
older_without_ipv6() { # the newest copy is from a version that does not know the command
  local copy; copy=$(find /var/lib/podnest/updates -name '*_update' | sort | tail -1)
  rm "$copy/files/ipv6.yml" && sed -i 's/ || files+=(-f "$app\/files\/ipv6.yml")$/ || fail "asked for a file that is not there"/' "$copy/files/podnest-admin"
}
only_ipv6() {
  local db=$1 web caddy listen=/proc/sys/net/ipv6/conf/far-test0/accept_ra
  echo; echo "== $db: a server that has only IPv6"
  newest 0.1.0; forget
  check "installs" install_podnest --database "$db"
  check "without IPv6" is "$(has_network6)" false
  check "needs on or off" no admin ipv6
  check "nothing to switch off" admin ipv6 off
  check "really" said "already off"
  if ! awk '$4 == "00" { found = 1 } END { exit !found }' /proc/net/if_inet6 2>/dev/null; then
    check "not on a server without IPv6" no admin ipv6 on --yes
    check "says why" said "no IPv6 address itself"
    check "and changes nothing" is "$(version) $(grep -c IPV6 /opt/podnest/.env)" "0.1.0 0"
    echo PODNEST_IPV6=on >>/opt/podnest/.env
    check "starts although it was switched on before Linux lost IPv6" admin start
    check "really" is "$(version) $(has_network6)" "0.1.0 false"
  fi
  check "a switch that is killed half way" no breaks "docker\\ network\\ rm\\ podnest-system_engine" env KILL=1 podnest-admin ipv6 off --yes
  check "it did stop there" really_broke
  check "leaves engine away" no docker inspect podnest-engine
  check "the same command goes on with it" admin ipv6 off --yes
  check "and Podnest runs again" all_is_well 0.1.0 '[]'
  check "a setting on a full disk" full_disk_keeps_settings
  sed -i /PODNEST_IPV6/d /opt/podnest/.env
  if [ ! -e /proc/net/if_inet6 ]; then
    echo "  SKIP  this machine has no IPv6 at all, so the rest was not tried"
    remove_all
    return
  fi

  check "there is a server with only IPv6" far_server
  ip addr add 2001:db8:7::1/64 dev far-test0 nodad
  check "this server reaches it" curl -fsS -m 5 -o /dev/null --noproxy '*' 'http://[2001:db8:7::2]:8022/'
  check "and learned the way out from its router" way_out
  check "Podnest does not reach it yet" no engine_reaches_far
  hosted_app; check "a hosted app answers" app_answers
  web=$(id_of podnest-web) caddy=$(id_of podnest-caddy)
  check "asks first" no admin ipv6 on
  check "and changes nothing without an answer" is "$(has_network6)" false
  visit & visitor=$!
  check "switches it on" admin ipv6 on --yes
  check "Podnest reaches it" engine_reaches_far
  check "no visit was lost" all_visits_good
  check "web and Caddy did not restart" is "$(id_of podnest-web) $(id_of podnest-caddy)" "$web $caddy"
  check "the server passes on IPv6 packets now" is "$(cat /proc/sys/net/ipv6/conf/all/forwarding)" 1
  check "and still listens to its router" is "$(cat $listen)" 2
  ip -6 route del default dev far-test0
  router_speaks
  check "so it learns the way out again" way_out
  check "also after a restart" grep -q 'far-test0/accept_ra = 2' /etc/sysctl.d/90-podnest-ipv6.conf
  check "nothing to do the second time" admin ipv6 on
  newest 0.2.0
  check "updates" admin update
  check "and still reaches it" engine_reaches_far
  newest 0.3.0
  check "an update that fails" no admin update
  check "still reaches it" engine_reaches_far
  check "goes back" admin back --yes
  check "and still reaches it" engine_reaches_far
  newest 0.2.0
  check "updates once more" admin update
  check "a copy from before this command" older_without_ipv6
  check "goes back to it while IPv6 is on" admin back --yes
  check "and Podnest runs without IPv6" is "$(version) $(has_network6)" "0.1.0 false"
  check "updates again" admin update
  check "and reaches it again" engine_reaches_far
  check "switches it off" admin ipv6 off --yes
  check "Podnest does not reach it any more" no engine_reaches_far
  check "but answers" is "$(version) $(has_network6)" "0.2.0 false"
  check "nothing is left for the next start" test ! -e /etc/sysctl.d/90-podnest-ipv6.conf
  check "a hosted app answers" app_answers
  check "switches it on again" admin ipv6 on --yes
  remove_all
  check "nothing is left for the next start" test ! -e /etc/sysctl.d/90-podnest-ipv6.conf
  no_far_server
}
no_far_server() { ip link del far-test0; ip netns pids podnest-far | xargs -r kill; ip netns del podnest-far; } 2>/dev/null

sites_are_away() { sleep 2; [ "$(docker inspect -f '{{.State.Running}}' podnest-caddy)" = false ] && ! site app.apps.podnest.test /; }
stopped_sites() {
  echo; echo "== sites that are stopped on purpose"
  newest 0.1.0; forget
  check "installs" install_podnest
  site $domain "/test/add?note=first" >/dev/null
  hosted_app
  check "a hosted app answers" app_answers
  check "asks first" no admin stop-sites
  check "and does nothing without an answer" app_answers
  check "status says nothing about it" admin status
  check "really" no said "stopped on purpose"
  check "stops them" admin stop-sites --yes
  check "says how to go on" said "podnest-admin start-sites"
  check "nobody can visit" sites_are_away
  check "status says so" admin status
  check "with the command" said "stopped on purpose.*start-sites"
  check "'start' leaves them stopped" admin start
  check "really" sites_are_away
  newest 0.2.0
  check "updates meanwhile" admin update
  check "to the new version" is "$(docker inspect -f '{{.Config.Image}}' podnest-web)" "$image:0.2.0"
  check "and leaves them stopped" sites_are_away
  newest 0.3.0
  check "an update that fails" no admin update
  check "leaves them stopped too" sites_are_away
  check "goes back meanwhile" admin back --yes
  check "and leaves them stopped" sites_are_away
  newest 0.5.0; admin update
  check "does not replace Caddy meanwhile" no admin update --with-caddy --yes
  check "and says why" said "podnest-admin start-sites"
  check "nor changes the domains" no admin change-domain --domain new.test --apps-domain apps.new.test --yes
  check "and says why" said "podnest-admin start-sites"
  if [ -d /run/systemd/system ]; then
    systemctl restart docker
    for _ in $(seq 60); do [ "$(docker inspect -f '{{.State.Running}}' podnest-web 2>/dev/null)" = true ] && break; sleep 1; done
    check "they stay stopped when Docker starts again" sites_are_away
  fi
  docker run -d --name podnest-test-port --network host caddy:2.11.9-alpine caddy respond --listen :443 other >/dev/null
  check "says when they cannot start" no admin start-sites
  check "with Docker's reason" said "443.*in use"
  docker rm -f podnest-test-port >/dev/null
  check "lets visitors in again" admin start-sites
  check "a hosted app answers" app_answers
  check "the dashboard too" wait_for_dashboard
  check "with its data" is "$(notes)" '["first"]'
  check "Caddy starts with the server again" is "$(docker inspect -f '{{.HostConfig.RestartPolicy.Name}}' podnest-caddy)" unless-stopped
  check "nothing to do the second time" admin start-sites
  remove_all
}

breaks() { # breaks "a command line that fails" command... Only the first time, or each time with ALWAYS=1. KILL=1 kills who ran it
  local pattern=$1 program; shift
  mkdir -p "$work/breaks"; rm -f "$work/broke"
  for program in docker cp; do
    printf '#!/bin/bash\nif [[ "%s $*" == %s ]] && { [ -n "${ALWAYS:-}" ] || [ ! -e %q ]; }; then : >%q; echo "%s: broken on purpose" >&2; [ -z "${KILL:-}" ] || kill -9 $PPID; exit 1; fi\nexec %q "$@"\n' \
      $program "$pattern" "$work/broke" "$work/broke" $program "$(command -v $program)" >"$work/breaks/$program"
  done
  chmod +x "$work"/breaks/*
  PATH="$work/breaks:$PATH" "$@"
}
really_broke() { [ -e "$work/broke" ]; }
all_is_well() { # version, notes. Podnest answers, and nothing of the update is left
  is "$(version) $(notes)" "$1 $2" && is "$(ls /var/lib/podnest/updates/in-progress /opt/podnest/files.new 2>/dev/null)" ""
}
broken_updates() {
  local db=$1 copy="cp\\ -a\\ -t\\ *updates/*/data/*"
  [ "$db" = sqlite ] || copy="docker\\ *pg_dump*"
  echo; echo "== $db: updates that break half way"
  newest 0.1.0; forget
  check "installs" install_podnest --database "$db"
  site $domain "/test/add?note=first" >/dev/null
  hosted_app; check "a hosted app answers" app_answers
  newest 0.2.0

  visit & visitor=$!
  check "a copy of the database that fails is reported" no breaks "$copy" admin update
  check "it did fail there" really_broke
  check "says that Podnest is back" said "^Error: .*Podnest is back on version 0.1.0"
  check "and it is" all_is_well 0.1.0 '["first"]'
  check "no half copy is left" is "$(ls /var/lib/podnest/updates)" ""
  check "new files that cannot be put in place are reported" no breaks "cp\\ -a\\ *files.next*" admin update
  check "it did fail there" really_broke
  check "and the old version is back" all_is_well 0.1.0 '["first"]'
  check "hosted sites miss no visit" all_visits_good

  rm -f $run_dir/update-status.json
  echo 0.2.0 >$run_dir/update-request
  check "the same, asked for in the dashboard" no breaks "$copy" podnest-admin requested-update
  check "the dashboard hears that it failed" grep '"state":"failed","version":"0.1.0".*Podnest is back on version 0.1.0' $run_dir/update-status.json
  check "and can show it" all_is_well 0.1.0 '["first"]'

  newest 0.3.0
  check "a version that does not start, and a first try to go back that fails" no breaks "cp\\ -a\\ */updates/*/data/.*" admin update
  check "it did fail there" really_broke
  check "goes back with the second try" all_is_well 0.1.0 '["first"]'

  check "a step that fails each time" no env ALWAYS=1 bash -c "$(declare -f breaks); work='$work' breaks 'docker\\ compose\\ *up\\ -d\\ --no-deps\\ web\\ engine' podnest-admin update"
  check "keeps the note" test -s /var/lib/podnest/updates/in-progress
  check "so that this repairs it later" admin recover
  check "really" all_is_well 0.1.0 '["first"]'

  # It gives up at once, but Podnest comes up a moment later and people go on working.
  check "an old version that starts too slowly" no env PODNEST_HEALTH_SECONDS=0 podnest-admin update
  for _ in $(seq 60); do version >/dev/null 2>&1 && [ "$(status $domain /test/notes)" = 200 ] && break; sleep 0.5; done
  check "keeps the note too" test -s /var/lib/podnest/updates/in-progress
  site $domain "/test/add?note=later" >/dev/null
  check "a repair after that" admin recover
  check "never undoes what people did since" all_is_well 0.1.0 '["first", "later"]'
  site $domain "/test/remove?note=later" >/dev/null

  newest 0.2.0
  KILL=1 breaks "cp\\ -a\\ *files.next*" podnest-admin update >/dev/null 2>&1 </dev/null
  check "an update that was killed" really_broke
  : >/opt/podnest/compose.yml; sleep 1
  check "is repaired within a minute, also with a damaged Compose file" /opt/podnest/files/podnest-room
  check "really" all_is_well 0.1.0 '["first"]'

  podnest-admin update 2>&1 </dev/null | head -n 1 >/dev/null
  check "a terminal that is gone leaves nothing half done" is "$(notes)$(ls /var/lib/podnest/updates/in-progress 2>/dev/null)" '["first"]'
  admin update
  check "updates when nothing breaks" is "$(version)" 0.2.0
  site $domain "/test/add?note=second" >/dev/null
  check "going back that breaks is reported" no breaks "$copy" admin back --yes
  check "it did fail there" really_broke
  check "and changes nothing" all_is_well 0.2.0 '["first", "second"]'
  if [ "$db" = sqlite ]; then
    check "a PostgreSQL that cannot be removed is reported" no breaks "docker\\ compose\\ *rm\\ -sf\\ postgres" admin back --yes
    check "it did fail there" really_broke
    check "with Docker's reason" said "docker: broken on purpose"
    check "and changes nothing" all_is_well 0.2.0 '["first", "second"]'
  fi
  check "goes back when nothing breaks" admin back --yes
  check "without Docker's note that there was nothing to remove" no said "stopped containers"
  check "really" all_is_well 0.1.0 '["first"]'
  if [ "$db" = sqlite ]; then
    check "a move to PostgreSQL that breaks is reported" no breaks "$copy" admin use-postgres --yes
    check "it did fail there" really_broke
    check "and stays on SQLite" all_is_well 0.1.0 '["first"]'
  fi
  remove_all
}

automatic_updates() { # what the server does when engine asks by itself, once a day
  local before copies undone
  echo; echo "== automatic updates"
  newest 0.1.0; forget
  check "installs" install_podnest
  newest 0.2.0; ask_for_update latest 120 automatic
  check "update to a new version" said '"state":"done","version":"0\.2\.0","tried":"0\.2\.0"'
  newest 0.3.0; mkdir -p "$work/full"
  printf '#!/bin/bash\n[ -e /var/lib/podnest/updates/in-progress ] || exec %q "$@"\nprintf "disk\\nx 9 9 50 99%%%% /\\n"\n' "$(command -v df)" >"$work/full/df"; chmod +x "$work/full/df"
  check "a version that does not start on a full disk" no env PATH="$work/full:$PATH" podnest-admin update
  check "is not left out later" test ! -e /var/lib/podnest/updates/left-out
  ask_for_update latest 120 automatic
  check "say when it does not start" said '"state":"failed","version":"0\.2\.0","tried":"0\.3\.0".*update to 0\.3\.0 failed'
  before=$(docker inspect -f '{{.Id}} {{.State.StartedAt}}' podnest-web podnest-engine) copies=$(ls /var/lib/podnest/updates)
  ask_for_update latest 120 automatic
  check "leave it out the next day" said '"state":"failed","version":"0\.2\.0","tried":"0\.3\.0".*did not start before'
  check "without stopping anything" is "$(docker inspect -f '{{.Id}} {{.State.StartedAt}}' podnest-web podnest-engine) $(ls /var/lib/podnest/updates)" "$before $copies"
  if [ -d /run/systemd/system ]; then check "which is no failure for systemd" is "$(systemctl show -p Result --value podnest-update.service)" success; fi
  docker stop podnest-test-registry >/dev/null; ask_for_update latest 120 automatic
  check "say when there is no internet" said '"state":"failed","version":"0\.2\.0","tried":"".*Could not download'
  docker start podnest-test-registry >/dev/null; sleep 1
  ask_for_update latest 120 automatic
  check "still leave that version out" is "$(docker inspect -f '{{.Id}} {{.State.StartedAt}}' podnest-web podnest-engine)" "$before"
  newest 0.1.0; ask_for_update latest 120 automatic
  check "find nothing to do when this one is newer than the newest release" said '"state":"done","version":"0\.2\.0"'
  newest 0.3.0; ask_for_update latest
  check "a person may try that version again" said '"state":"failed","version":"0\.2\.0".*update to 0\.3\.0 failed'
  newest 0.5.0; ask_for_update latest 120 automatic
  check "go on with the version after it" said '"state":"done","version":"0\.5\.0","tried":"0\.5\.0"'
  check "and forget the one before" test ! -e /var/lib/podnest/updates/left-out

  check "going back from it" admin back --yes
  undone=$(basename /var/lib/podnest/updates/*_undone)
  before=$(docker inspect -f '{{.Id}} {{.State.StartedAt}}' podnest-web podnest-engine)
  ask_for_update latest 120 automatic
  check "automatic updates do not install it again" said '"state":"done","version":"0\.2\.0".*went back from 0\.5\.0'
  check "without stopping anything" is "$(docker inspect -f '{{.Id}} {{.State.StartedAt}}' podnest-web podnest-engine)" "$before"
  check "going back once more" admin back --yes
  ask_for_update latest 120 automatic
  check "does not bring it back either" said '"state":"done","version":"0\.1\.0".*went back from 0\.5\.0'
  newest 0.2.0; ask_for_update latest 120 automatic
  check "another version is installed" said '"state":"done","version":"0\.2\.0","tried":"0\.2\.0"'
  newest 0.5.0
  check "a person may install it again" admin update
  check "really" is "$(version)" 0.5.0
  check "then it is not left out any more" test ! -e /var/lib/podnest/updates/left-out
  admin back --yes; undone=$(basename /var/lib/podnest/updates/*_undone)
  check "nor after going back was undone" admin back --yes --to "$undone"
  check "really" is "$(version) $(ls /var/lib/podnest/updates/left-out 2>/dev/null)" "0.5.0 "

  # Going back to a version that does not know all this. Its engine stops at a failed update.
  sed -i 's/left-out/left-0ut/g' /var/lib/podnest/updates/*_update/files/podnest-admin
  check "going back to a version from before this" admin back --yes
  check "keeps its engine from updating again too" grep '"state":"failed","version":"0.1.0","tried":"0.5.0","message":"Somebody went back' $run_dir/update-status.json
  check "and tells later versions that nothing failed" grep '"went_back":true' $run_dir/update-status.json
  newest 0.2.0
  check "an update in a terminal after that" admin update
  check "really" is "$(version)" 0.2.0
  check "leaves no failure behind" test ! -e $run_dir/update-status.json
  remove_all
}

# Who Caddy says came: from the other server over IPv6, or from here over IPv4.
who_route() {
  curl -fsS --unix-socket /var/lib/podnest/run/caddy/admin.sock -X PUT -H 'Content-Type: application/json' http://localhost/config/apps/http/servers/podnest/routes/0 \
    -d '{"match":[{"host":["who.apps.podnest.test"]}],"handle":[{"handler":"static_response","body":"{http.request.remote.host}"}]}'
}
comes_as() { ip netns exec podnest-far curl -ksS -m 5 --noproxy '*' --resolve 'who.apps.podnest.test:443:[2001:db8:7::1]' https://who.apps.podnest.test/; }
front_has_network6() { docker network inspect -f '{{.EnableIPv6}}' podnest; }
helper_in_front() { docker inspect -f '{{range $n, $_ := .NetworkSettings.Networks}}{{$n}} {{end}}' podnest-test-port | grep -qw podnest; }
ipv6_visitors() {
  local old
  echo; echo "== visitors who come over IPv6"
  newest 0.1.0; forget
  check "installs" install_podnest
  check "without IPv6" is "$(front_has_network6)" false
  check "needs on or off" no admin ipv6-visitors
  check "nothing to switch off" admin ipv6-visitors off
  check "really" said "already off"
  if ! awk '$4 == "00" { found = 1 } END { exit !found }' /proc/net/if_inet6 2>/dev/null; then
    check "not on a server without IPv6" no admin ipv6-visitors on --yes
    check "says why" said "has no IPv6 address"
    check "and changes nothing" is "$(version) $(grep -c IPV6 /opt/podnest/.env)" "0.1.0 0"
  fi
  hosted_app; who_route
  docker run -d --name podnest-test-port --network podnest caddy:2.11.9-alpine sleep 9999 >/dev/null # stands for a helper
  # Without IPv6, this tries at least that the network can be made again.
  echo PODNEST_IPV6_VISITORS=on >>/opt/podnest/.env
  check "a switch that is killed half way" no breaks "docker\\ network\\ rm\\ podnest" env KILL=1 podnest-admin ipv6-visitors off --yes
  check "it did stop there" really_broke
  check "leaves Caddy away" no docker inspect podnest-caddy
  check "the same command goes on with it" admin ipv6-visitors off --yes
  check "and Podnest runs again" all_is_well 0.1.0 '[]'
  check "a hosted app answers" app_answers
  check "a helper is back in the network" helper_in_front
  sed -i /PODNEST_IPV6/d /opt/podnest/.env
  if [ ! -e /proc/net/if_inet6 ]; then
    echo "  SKIP  this machine has no IPv6 at all, so the rest was not tried"
    docker rm -f podnest-test-port >/dev/null
    remove_all
    return
  fi

  check "there is a visitor with IPv6" far_server
  ip addr add 2001:db8:7::1/64 dev far-test0 nodad
  old=$(comes_as); echo "  before: $old"
  check "who seems to be somebody else at first" no is "$old" 2001:db8:7::2
  check "asks first" no admin ipv6-visitors on
  check "and changes nothing without an answer" is "$(front_has_network6)" false
  check "switches it on" admin ipv6-visitors on --yes
  check "now the address is the visitor's own" is "$(comes_as)" 2001:db8:7::2
  check "a hosted app answers" app_answers
  check "a helper is back in the network" helper_in_front
  check "the server still listens to its router" is "$(cat /proc/sys/net/ipv6/conf/far-test0/accept_ra)" 2
  check "nothing to do the second time" admin ipv6-visitors on
  newest 0.2.0
  check "updates" admin update
  check "and still sees who it is" is "$(comes_as)" 2001:db8:7::2
  check "the update does not ask to replace Caddy" no said "with-caddy"
  check "goes back" admin back --yes
  check "and still sees who it is" is "$(comes_as)" 2001:db8:7::2

  sed -i 's/^has_ipv6() {.*/has_ipv6() { false; }/' /opt/podnest/podnest-admin
  check "starts while the server has no IPv6 address for a moment" admin start
  check "a hosted app answers" app_answers
  check "the network stays as it is" is "$(front_has_network6)" true
  check "and still sees who it is" is "$(comes_as)" 2001:db8:7::2
  check "a helper is still in the network" helper_in_front

  check "updates again" admin update
  # As a version from before this command.
  rm /var/lib/podnest/updates/*_update/files/ipv6-visitors.yml
  check "a stop on purpose is not undone" admin stop-sites --yes
  check "going back waits for the sites" no admin back --yes
  check "says what to do" said "podnest-admin start-sites"
  check "sites run again" admin start-sites
  check "goes back to a version that does not know this" admin back --yes
  check "says what it means" said "cannot show apps who comes over IPv6"
  check "and Podnest runs" all_is_well 0.1.0 '[]'
  check "a hosted app answers" app_answers
  check "a helper is back in the network" helper_in_front
  check "the network has no IPv6 there" is "$(front_has_network6)" false
  check "updates from there" admin update
  check "says how to have it again" said "podnest-admin ipv6-visitors on"
  check "a hosted app answers" app_answers
  check "switches it on again" admin ipv6-visitors on --yes
  check "and sees who it is" is "$(comes_as)" 2001:db8:7::2
  check "a helper is back in the network" helper_in_front
  check "switches it off" admin ipv6-visitors off --yes
  check "the network has no IPv6 any more" is "$(front_has_network6)" false
  check "a hosted app answers" app_answers
  check "nothing is left for the next start" test ! -e /etc/sysctl.d/90-podnest-ipv6.conf
  docker rm -f podnest-test-port >/dev/null
  remove_all
  no_far_server
}

other_web_server() { # address
  docker rm -f podnest-test-port >/dev/null 2>&1
  docker run -d --name podnest-test-port --network host caddy:2.11.9-alpine caddy respond --listen "$1:80" other >/dev/null
  for _ in $(seq 20); do grep -q ':0050 0*:0000 0A' /proc/net/tcp && return; sleep 0.5; done
}
other_answers() { is "$(curl -sS -m 5 --noproxy '*' http://127.0.0.3/)" other; }
one_address() { # the whole of 127.0.0.0/8 is on this server, so these stand for two addresses
  export PODNEST_CERTIFICATE_SECONDS=1
  echo "== on one address only"
  newest 0.1.0
  check "refuses what is no address" no install_podnest --bind example.com
  check "and says why" said "must be one IPv4 address"
  check "refuses an address of another server" no install_podnest --bind 192.0.2.77
  check "and says why" said "does not have the address 192.0.2.77"
  other_web_server ""
  check "stops if another web server uses all addresses" no install_podnest --bind 127.0.0.2
  check "and says so" said "Port 80 is already used"
  other_web_server 127.0.0.3
  check "without the option, one other address is enough to stop" no install_podnest
  check "and it says so" said "Port 80 is already used"
  check "installs next to it" install_podnest --bind 127.0.0.2
  front=127.0.0.2
  check "the dashboard answers there" wait_for_dashboard
  check "the other web server still answers" other_answers
  check "and nobody on a third address" no curl -ksS -m 5 --noproxy '*' https://127.0.0.1/
  # The stand-in of engine does not tell Caddy, so only the old names answer here.
  admin change-domain --domain new.test --apps-domain apps.new.test --without-certificates --yes
  check "podnest-admin finds the dashboard there too" admin change-domain --back --yes
  newest 0.2.0
  check "updates" admin update --with-caddy --yes
  check "to the new version" is "$(docker inspect -f '{{.Config.Image}}' podnest-web)" "$image:0.2.0"
  check "and stays on its address" is "$(docker port podnest-caddy | sed 's/.* //' | sort -u | tr '\n' ' ')" "127.0.0.2:443 127.0.0.2:80 "
  check "the other web server still answers" other_answers
  check "uninstalls, and keeps the data" admin uninstall --yes
  check "installs again on the same address" install_podnest
  check "the dashboard answers there" wait_for_dashboard
  remove_all
  front=127.0.0.1
}

own_authority() {
  local list
  echo "== a company's own certificate authority"
  newest 0.1.0
  check "installs" install_podnest
  site $domain "/test/add?note=first" >/dev/null
  # Both are made here, and only the authority's certificate is given to Podnest.
  (cd "$work" && openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=Company" -addext keyUsage=critical,keyCertSign -keyout ca.key -out ca.pem &&
    openssl req -newkey rsa:2048 -nodes -subj "/CN=company.test" -keyout site.key -out site.csr &&
    openssl x509 -req -in site.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -extfile <(echo subjectAltName=DNS:company.test) -out site.pem &&
    cat site.pem site.key >both.pem && chmod 644 both.pem) >/dev/null 2>&1
  company() { # a server of theirs, in Podnest's network
    docker rm -f podnest-test-port >/dev/null 2>&1
    docker run -d --name podnest-test-port --network podnest -v "$work/both.pem:/both.pem:ro" --entrypoint python "$image:0.1.0" -c '
import http.server, ssl
server = http.server.HTTPServer(("", 8444), http.server.SimpleHTTPRequestHandler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain("/both.pem")
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()' >/dev/null
    sleep 1
  }
  check "nothing is set without it" no docker exec podnest-web printenv SSL_CERT_FILE
  list=$(docker exec podnest-web cat /etc/ssl/certs/ca-certificates.crt | grep -c BEGIN)
  check "needs a file" no admin trust
  check "refuses one that is missing" no admin trust "$work/nothing.pem"
  check "refuses one without a certificate" no admin trust "$work/ca.key"
  check "and says why" said "holds no certificate"
  sed '3s/.*/!!!!/' "$work/ca.pem" >"$work/bad.pem"
  check "refuses a damaged one" no admin trust "$work/bad.pem"
  check "and says so" said "number 1 in .* is damaged"
  check "nothing was changed by all that" no docker exec podnest-web printenv SSL_CERT_FILE
  cat "$work/ca.key" "$work/ca.pem" >"$work/mixed.pem"
  check "trusts it" admin trust "$work/mixed.pem"
  check "without taking the private key" no grep -rl "PRIVATE KEY" /var/lib/podnest/certificates
  both_trust() {
    local one file
    for one in podnest-web podnest-engine; do
      file=$(docker exec $one printenv SSL_CERT_FILE) || return 1
      is "$(docker exec $one printenv GIT_SSL_CAINFO)" "$file" || return 1
      docker exec $one cat "$file" >"$work/list" || return 1
      is "$(grep -c BEGIN "$work/list")" "$1" || return 1
      no docker exec $one sh -c "echo x >>$file" || return 1
    done
    [ "$1" = "$list" ] || openssl verify -CAfile "$work/list" "$work/site.pem"
  }
  check "web and engine have it next to the public ones, and cannot change it" both_trust $((list + 1))
  company
  answers_company() { docker exec podnest-web python -c '
import socket, ssl, sys
raw = socket.create_connection(("podnest-test-port", 8444), 5)
ssl.create_default_context().wrap_socket(raw, server_hostname="company.test")'; }
  check "a program in there reaches the company's server" answers_company
  check "the data is still there" is "$(notes)" '["first"]'
  newest 0.2.0
  check "updates" admin update
  check "it stays through an update" both_trust $((list + 1))
  check "goes back" admin back --yes
  check "and through going back" both_trust $((list + 1))
  cat "$work/ca.pem" "$work/site.pem" >"$work/two.pem"
  check "takes two at once" admin trust "$work/two.pem"
  check "instead of the one before" both_trust $((list + 2))
  check "uninstalls, and keeps the data" admin uninstall --yes
  check "installs again" install_podnest
  check "and still trusts them" both_trust $((list + 2))
  check "forgets them" admin trust --remove
  check "as it was at first" no docker exec podnest-web printenv SSL_CERT_FILE
  check "and no longer reaches the company's server" no answers_company
  remove_all
}

before_restart() {
  echo "== before the restart"
  newest 0.2.0
  check "installs" install_podnest
  site $domain "/test/add?note=first" >/dev/null
  hosted_app
  check "a hosted app answers" app_answers
  newest 0.4.0
  PODNEST_HEALTH_SECONDS=600 setsid podnest-admin update >/dev/null 2>&1 </dev/null &
  for _ in $(seq 80); do docker inspect -f '{{.Config.Image}} {{.State.Running}}' podnest-web 2>/dev/null | grep '0.4.0 true' >/dev/null && break; sleep 0.25; done
  check "an update is half way" grep switching /var/lib/podnest/updates/in-progress
  sync
  echo "Restart the server now. After it, run: $0 after-restart"
}

after_restart() {
  echo "== after the restart"
  for _ in $(seq 90); do [ ! -e /var/lib/podnest/updates/in-progress ] && break; sleep 1; done
  if [ -d /run/systemd/system ]; then
    check "podnest-recover did the repair" is "$(systemctl show -p Result -p ExecMainStatus --value podnest-recover.service | sort | tr '\n' ' ')" "0 success "
  fi
  check "the update is no longer half way" test ! -e /var/lib/podnest/updates/in-progress
  check "the version and data from before it are back" is "$(version) $(notes)" '0.2.0 ["first"]'
  check "a hosted app came back by itself" app_answers
  check "with the firewall rules" test "$(rules)" -gt 10
  check "web reaches engine" is "$(site $domain /test/engine)" '"HTTP/1.0 200 OK"'
  remove_all
}

version_order() {
  echo "== the order of versions"
  local older newer
  eval "$(sed -n '/^is_older()/,/^}/p' "$install/server/podnest-admin")"
  while read -r older newer; do
    check "$older is older than $newer" is_older "$older" "$newer"
    check "$newer is not older than $older" no is_older "$newer" "$older"
  done <<<$'0.1.0-beta.1 0.1.0\n0.1.0-beta.2 0.1.0-beta.10\n0.1.0 0.1.1-beta.1\n0.9.0 0.10.0'
}

result() { echo; echo "$passed passed, $failed failed"; [ "$failed" = 0 ]; }

if ! command -v docker >/dev/null; then clean_server; fi
docker info >/dev/null 2>&1 || { echo "Docker is not running."; exit 2; }
case ${1:-all} in
  before-restart)
    trap 'rm -rf "$work"' EXIT
    prepare
    before_restart
    ;;
  after-restart)
    trap cleanup EXIT
    after_restart
    ;;
  to-postgres)
    trap cleanup EXIT
    prepare
    to_postgres
    ;;
  damaged-database)
    trap cleanup EXIT
    prepare
    damaged_database
    ;;
  lost-server)
    trap cleanup EXIT
    prepare
    lost_server
    ;;
  change-domain)
    trap cleanup EXIT
    prepare
    change_domain
    ;;
  broken-updates)
    trap cleanup EXIT
    prepare
    for db in ${2:-sqlite postgres}; do broken_updates "$db"; done
    ;;
  automatic-updates)
    trap cleanup EXIT
    prepare
    automatic_updates
    ;;
  ipv6-visitors)
    trap cleanup EXIT
    prepare
    ipv6_visitors
    ;;
  ipv6)
    trap cleanup EXIT
    prepare
    only_ipv6 "${2:-postgres}"
    ;;
  stopped-sites)
    trap cleanup EXIT
    prepare
    stopped_sites
    ;;
  one-address)
    trap cleanup EXIT
    prepare
    one_address
    ;;
  own-authority)
    trap cleanup EXIT
    prepare
    own_authority
    ;;
  sqlite | postgres | all)
    trap cleanup EXIT
    prepare
    version_order
    for db in sqlite postgres; do case ${1:-all} in all | "$db") scenario "$db" ;; esac; done
    [ "${1:-all}" != all ] || { to_postgres; damaged_database; lost_server; change_domain; only_ipv6 postgres; ipv6_visitors; stopped_sites; broken_updates sqlite; broken_updates postgres; automatic_updates; one_address; own_authority; }
    ;;
  *) echo "Unknown: $1"; exit 2 ;;
esac
result
