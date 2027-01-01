#!/usr/bin/env bash
# The public install on a fresh, rented server, a real restart, and four power cuts. It runs by itself:
# the server restarts five times, and the script goes on after each. It takes about 40 minutes, and an
# hour more for the memory after an idle hour.
#
#   PODNEST_THROWAWAY=yes WIPE=<the server's name> ./real-server.sh start    # as root, on a new, empty server
#   /root/podnest-trial/run.sh report                                        # what it found so far
#
# At the end it uninstalls Podnest with all apps and data. KEEP=1 leaves it there. Then the owner's email and
# password are in /root/podnest-trial/login, and an API key that may do everything in /root/podnest-trial/api-key.
# A power cut is the kernel's own "restart now, write nothing to the disk", which is as sudden as a cable.
#
# In a container that plays a server there is no such thing, and it would restart the machine below. So there
# the script only writes the file /root/podnest-trial/cut, and whoever plays kills the container.
# INSTALL is then the command that installs, and TLS=internal skips the check of the certificate.
set -uo pipefail
dir=/root/podnest-trial log=$dir/report.txt
case ${1:-} in
  report) cat $log; exit ;;
  start | go-on) ;;
  *) sed -n '2,16s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
[ "$(id -u)" = 0 ] || { echo "Run it as root."; exit 2; }
played=0; systemd-detect-virt -cq && played=1

refuse() { echo "$1 Refusing, because this is only for a new, empty server. Nothing was changed."; exit 2; }
only_a_new_server() {
  local place found
  [ ! -e /opt/podnest ] && [ ! -e /var/lib/podnest ] && [ ! -e $dir ] || refuse "Podnest or an earlier try is already here."
  if command -v docker >/dev/null; then
    found=$(docker ps -aq 2>/dev/null) || refuse "Docker is installed but does not answer, so nobody can see what it holds."
    [ -z "$found" ] || refuse "Docker has containers."
    [ -z "$(docker volume ls -q)" ] || refuse "Docker has volumes."
  fi
  for place in /var/lib/docker/containers /var/lib/docker/volumes /srv /opt /mnt /media /data /backup /backups /var/www /var/lib/mysql /var/lib/postgresql; do
    found=$(find "$place" -mindepth 1 -maxdepth 1 ! -name lost+found ! -name containerd ! -name metadata.db ! -name backingFsBlockDev -print -quit 2>/dev/null)
    [ -z "$found" ] || refuse "$found is there."
  done
  # This script itself may lie in a home.
  found=$(find /root /home/* -mindepth 1 -maxdepth 1 ! -name '.*' ! -name snap ! -samefile "$0" -print -quit 2>/dev/null)
  [ -z "$found" ] || refuse "$found is there."
  found=$(findmnt -rno TARGET,SOURCE --real 2>/dev/null | awk '$2 ~ "^/dev/" && $2 !~ "loop" && $1 !~ "^/(boot.*|efi|etc/.*)?$" { print $1; exit }')
  [ -z "$found" ] || refuse "Another disk is mounted at $found."
  [ -z "$(ss -Hltn '( sport = :80 or sport = :443 )')" ] || refuse "A program already uses port 80 or 443."
}

if [ "$1" = start ]; then
  [ "${PODNEST_THROWAWAY:-}" = yes ] || { echo "Set PODNEST_THROWAWAY=yes on a server you can throw away."; exit 2; }
  only_a_new_server
  echo "On this server, $(hostname), the power is cut four times, and everything on it may be lost."
  # PODNEST_THROWAWAY may be set already for the other scripts, so this needs a word of its own.
  [ "${WIPE:-}" = "$(hostname)" ] || { echo "If that is right, add this in front: WIPE=$(hostname)   Nothing was changed."; exit 2; }
  mkdir -p $dir; cp "$0" $dir/run.sh
  { echo "INSTALL=$(printf %q "${INSTALL:-curl -fsSL https://podnest.dev/install.sh | sh}")"; echo "TLS=${TLS:-public}"; echo "KEEP=${KEEP:-}"; echo "IDLE=${IDLE:-3600}"; } >$dir/choices
  echo install >$dir/phase
  cat >/etc/systemd/system/podnest-trial.service <<T
[Unit]
After=network-online.target docker.service
Wants=network-online.target
[Service]
Environment=HOME=/root
ExecStart=/bin/bash $dir/run.sh go-on
StandardOutput=append:$dir/output.txt
StandardError=append:$dir/output.txt
[Install]
WantedBy=multi-user.target
T
  systemctl daemon-reload; systemctl enable -q podnest-trial; systemctl start podnest-trial
  echo "It runs now. The server restarts five times. Look later with: $dir/run.sh report"
  exit
fi

. $dir/choices; rm -f $dir/cut $dir/restart
say() { echo "$(date +%T) $*" | tee -a $log; }
check() { local what=$1; shift
  if "$@" >$dir/check 2>&1; then say "  ok    $what"; else say "  FAIL  $what"; cut -c1-400 $dir/check | tail -12 | sed 's/^/                  /' | tee -a $log; fi; }
is() { [ "$1" = "$2" ] || { echo "got: $1"; echo "expected: $2"; return 1; }; }
next() { echo "$1" >$dir/phase; sync; }
setting() { sed -n "s/^$1=//p" /opt/podnest/.env 2>/dev/null; }
domain=$(setting PODNEST_DASHBOARD_DOMAIN) apps=$(setting PODNEST_APPS_DOMAIN)
# The public way in, with the certificate checked. Only a played server has no real one.
ask() { if [ "$TLS" = internal ]; then curl -ksS -m 20 --noproxy "$1" --resolve "$1:443:127.0.0.1" "${@:2}"; else curl -sS -m 20 "${@:2}"; fi; }
call() { ask "$domain" -b $dir/cookies -c $dir/cookies -w '\n%{http_code}\n' -X "$1" ${3:+-H 'Content-Type: application/json' -d "$3"} "https://$domain/api/v1$2"; }
code() { call "$@" | tail -n 1; }
id() { grep -oE "\"id\":\"$1_[^\"]*\"" | head -n 1 | cut -d'"' -f4; }
field() { sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p" | head -n 1; }
page() { ask "$1.$apps" "https://$1.$apps/" 2>&1; }
dashboard_opens() {
  local i
  for i in $(seq 90); do [ "$(ask "$domain" -o /dev/null -w '%{http_code}' "https://$domain/" 2>$dir/why)" = 200 ] && return; sleep 1; done
  cat $dir/why; return 1
}
says() { local i; for i in $(seq "${3:-60}"); do [ "$(page "$1")" = "$2" ] && return; sleep 1; done; echo "got: $(page "$1")"; return 1; }
keep() { declare -p "$1" >>$dir/choices; }
state_of() { call GET "/$1" | field state; }
becomes() { local i s; for i in $(seq "${3:-300}"); do s=$(state_of "$1"); [ "$s" = "$2" ] && return; sleep 1; done; echo "got: $s"; call GET "/$1"; return 1; }
sql() { docker exec "$(docker ps -q --filter "label=dev.podnest.service=$orders" | head -n 1)" psql -h 127.0.0.1 -U app -d app -tAc "$1"; }
sql_says() { local i; for i in $(seq 90); do [ "$(sql "$1" 2>/dev/null)" = "$2" ] && return; sleep 1; done; sql "$1"; return 1; }
messages() { grep -c "\"event\":\"$1\"" $dir/messages 2>/dev/null; }
new_service() { call POST /services "{\"environment_id\":\"$environment\",$1}" | tee $dir/answer | id svc; }
deploy() { call POST "/services/$1/deploys" '{}' | id dep; }
cut_power() {
  say "the power goes off now"; messages server.restarted >$dir/told
  sync $log $dir/phase $dir/choices
  if [ $played = 1 ]; then touch $dir/cut; sleep 600; fi
  echo 1 >/proc/sys/kernel/sysrq; echo b >/proc/sysrq-trigger; sleep 60
}
receiver() { # every message of Podnest goes into a file
  command -v python3 >/dev/null || { apt-get update -q; DEBIAN_FRONTEND=noninteractive apt-get install -yq --no-install-recommends python3; } >/dev/null 2>&1
  cat >$dir/receiver.py <<'T'
import http.server, sys
class Receiver(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        text = self.rfile.read(int(self.headers.get("content-length", 0)))
        with open("/root/podnest-trial/messages", "ab") as file: file.write(text.replace(b"\n", b" ") + b"\n")
        self.send_response(200); self.end_headers()
    def log_message(self, *args): pass
http.server.ThreadingHTTPServer((sys.argv[1], 8099), Receiver).serve_forever()
T
  address=$(ip -4 -o addr show docker0 | grep -oE 'inet [0-9.]+' | cut -d' ' -f2); keep address
  printf '[Unit]\nAfter=docker.service\n[Service]\nExecStart=/usr/bin/python3 %s/receiver.py %s\nRestart=always\nRestartSec=1\nStartLimitBurst=1000\n[Install]\nWantedBy=multi-user.target\n' $dir "$address" >/etc/systemd/system/podnest-trial-messages.service
  systemctl daemon-reload; systemctl enable -q --now podnest-trial-messages
}
answers() { # app, one of these words
  local i now
  for i in $(seq 240); do now=$(page "$1"); for word in "${@:2}"; do [ "$now" = "$word" ] && return; done; sleep 1; done
  echo "got: $now"; return 1
}
back() { # what has to be true after each start, without anybody signing in
  say "the server is up again, $(cut -d. -f1 /proc/uptime) s after its start"
  check "the first site answers by itself, in its old or new version" answers shop "$shop_old" "$shop_says"
  check "the second too" says site "site" 60
  say "        $(cut -d. -f1 /proc/uptime) s after the start of the server"
  check "the dashboard answers" is "$(for i in $(seq 120); do [ "$(code GET /system/health)" = 200 ] && break; sleep 1; done; code GET /system/health)" 200
  check "the session from before still works" is "$(code GET /me)" 200
  check "the database has all its rows" sql_says "select count(*) from orders" 1000
  check "a file in a volume is whole" is "$(docker exec "$(docker ps -q --filter "label=dev.podnest.service=$shop" | head -n 1)" cat /files/kept 2>&1)" kept
  check "Podnest's own database is whole" sh -c "podnest-admin status && ! docker logs podnest-web 2>&1 | grep -i 'malformed\|damaged'"
  check "no unit of the system failed" is "$(systemctl --failed --no-legend --plain | grep podnest)" ""
  check "the firewall rules are set" sh -c '[ "$(iptables -t mangle -S | grep -c PODNEST)" -gt 10 ]'
  # Podnest asks the kernel when it started, and a played server shares the kernel of the machine below.
  [ $played = 0 ] || return
  sleep 75
  check "one message says that the server restarted" is "$(($(messages server.restarted) - $(cat $dir/told)))" 1
  tail -n 1 $dir/messages | grep -o '"text":"[^"]*"' | sed 's/^/                  /' | tee -a $log
}

case $(cat $dir/phase) in
install)
  . /etc/os-release
  say "== $PRETTY_NAME, $(uname -m), $(nproc) processors, $(awk '/^MemTotal/ { print int($2 / 1024) }' /proc/meminfo) MB of memory, $(df -h / | awk 'NR == 2 { print $4 }') free"
  start=$(date +%s)
  bash -c "$INSTALL" >$dir/install.txt 2>&1; check "the public line installs Podnest" test $? = 0
  say "        took $(($(date +%s) - start)) s: $(docker inspect -f '{{index .Config.Labels "org.opencontainers.image.version"}}' podnest-web)"
  domain=$(setting PODNEST_DASHBOARD_DOMAIN) apps=$(setting PODNEST_APPS_DOMAIN)
  check "the dashboard opens with a certificate that is trusted" dashboard_opens
  (umask 077; echo "ada@example.com $(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')" >$dir/login); read -r email password <$dir/login
  check "the setup link makes the first account" is "$(code POST /setup "{\"token\":\"$(cat /var/lib/podnest/data/setup-token)\",\"email\":\"$email\",\"name\":\"Ada\",\"password\":\"$password\"}")" 201
  team=$(call GET /me | id team); call POST /projects "{\"team_id\":\"$team\",\"name\":\"Trial\"}" >/dev/null
  if [ -n "$KEEP" ]; then # for what comes after this script
    (umask 077; call POST /api-keys "{\"team_id\":\"$team\",\"name\":\"Trial\",\"permissions\":[\"*\"]}" | field token >$dir/api-key)
    check "a key for the tests after this one works" is "$(ask "$domain" -H @<(echo "Authorization: Bearer $(cat $dir/api-key)") -o /dev/null -w '%{http_code}' "https://$domain/api/v1/projects")" 200
  fi
  environment=$(call GET "/environments?project_id=$(call GET /projects | id prj)" | id env); keep team; keep environment
  receiver
  check "messages have a place to go" is "$(code POST /notification-targets "{\"team_id\":\"$team\",\"provider\":\"webhook\",\"name\":\"Here\",\"settings\":{\"url\":\"http://$address:8099/\"},\"events\":[\"*\"]}")" 200
  shop=$(new_service '"kind":"app","name":"Shop","source":{"kind":"image","repo":"caddy:2.11.9-alpine"},"settings":{"port":8080,"start_command":"sh -c \"sleep 3; caddy respond --listen :8080 $WORD\""}'); keep shop; shop_says=one shop_old=one; keep shop_says; keep shop_old
  call POST "/services/$shop/env-vars" '{"name":"WORD","value":"one"}' >/dev/null
  call POST "/services/$shop/volumes" '{"name":"files","mount_path":"/files"}' >/dev/null
  site=$(new_service '"kind":"app","name":"Site","dockerfile":"FROM caddy:2.11.9-alpine\nRUN echo built on this server >/built\nCMD [\"caddy\", \"respond\", \"--listen\", \":8080\", \"site\"]\n","settings":{"port":8080}'); keep site
  orders=$(new_service '"kind":"database","name":"Orders","database":{"engine":"postgres","version":"17"}'); keep orders
  deploy "$shop" >/dev/null; deploy "$site" >/dev/null
  check "a ready image is live, with a trusted certificate" says shop one 240
  check "an app that this server built is live" says site site 300
  check "a database runs" sql_says "select 1" 1
  # Enough data that a backup takes some time.
  sql "create table orders as select n, md5(n::text) as name from generate_series(1, 1000) n" >/dev/null
  sql "create table large as select n, md5(n::text) || md5((n + 1)::text) as text from generate_series(1, ${ROWS:-6000000}) n" >/dev/null
  docker exec "$(docker ps -q --filter "label=dev.podnest.service=$shop" | head -n 1)" sh -c 'echo kept >/files/kept'
  store=$(call POST /backup-stores "{\"team_id\":\"$team\",\"kind\":\"local\",\"name\":\"Here\",\"settings\":{}}" | id bst)
  [ -n "$store" ] || store=$(call GET /backup-stores | grep -oE '"id":"[^"]*"' | head -n 1 | cut -d'"' -f4); keep store
  sleep 60; echo 0 >$dir/told
  next after-restart; say "== a normal restart"; messages server.restarted >$dir/told; sync
  if [ $played = 1 ]; then touch $dir/restart; sleep 600; fi
  systemctl reboot; sleep 60
  ;;
after-restart)
  back
  slow=$(new_service '"kind":"app","name":"Slow","dockerfile":"FROM caddy:2.11.9-alpine\nRUN sleep 40\nCMD [\"caddy\", \"respond\", \"--listen\", \":8080\", \"slow\"]\n","settings":{"port":8080}'); keep slow
  say "== power cut during a build"
  slow_deploy=$(deploy "$slow"); keep slow_deploy
  check "a build runs" becomes "deploys/$slow_deploy" building 60
  sleep 15; next after-build; cut_power
  ;;
after-build)
  back
  check "the build that was cut off ran again by itself" becomes "deploys/$slow_deploy" ready 400
  check "and its app is live" says slow slow 60
  say "== power cut while a new version is checked"
  call GET "/services/$shop/env-vars" | grep -oE '"id":"[^"]*"' | head -n 1 | cut -d'"' -f4 >$dir/word
  call PATCH "/services/$shop/env-vars/$(cat $dir/word)" '{"value":"two"}' >$dir/answer
  new=$(deploy "$shop"); keep new; shop_says=two; keep shop_says; shop_old=one; keep shop_old
  for i in $(seq 600); do case $(state_of "deploys/$new") in starting | checking) break ;; esac; done
  say "        it was: $(state_of "deploys/$new")"
  next after-check; cut_power
  ;;
after-check)
  back
  check "the new version is live in the end" becomes "deploys/$new" ready 200
  check "and visitors see it" says shop "$shop_says" 30
  say "== power cut in the moment of the switch"
  call PATCH "/services/$shop/env-vars/$(cat $dir/word)" '{"value":"three"}' >$dir/answer
  new=$(deploy "$shop"); keep new; shop_says=three; keep shop_says; shop_old=two; keep shop_old; next after-switch; sync
  for i in $(seq 1200); do [ "$(page shop)" = three ] && break; done
  cut_power
  ;;
after-switch)
  back
  check "the new version is live in the end" becomes "deploys/$new" ready 200
  check "and visitors see it" says shop "$shop_says" 30
  say "== power cut during a backup"
  backup=$(call POST /backups "{\"service_id\":\"$orders\",\"store_id\":\"$store\"}" | tee $dir/answer | id bak); [ -n "$backup" ] || backup=$(grep -oE '"id":"[^"]*"' $dir/answer | head -n 1 | cut -d'"' -f4); keep backup
  check "a backup runs" becomes "backups/$backup" running 60
  sleep 1; say "        it was: $(state_of "backups/$backup")"; next after-backup; cut_power
  ;;
after-backup)
  back
  for i in $(seq 400); do case $(state_of "backups/$backup") in done | failed) break ;; esac; sleep 1; done
  say "        the backup that was cut off is now: $(state_of "backups/$backup")"
  check "it ran again, or says that it failed" grep -qE '"state":"(done|failed)"' <(call GET "/backups/$backup")
  again=$(call POST /backups "{\"service_id\":\"$orders\",\"store_id\":\"$store\"}" | tee $dir/answer | grep -oE '"id":"[^"]*"' | head -n 1 | cut -d'"' -f4)
  check "a new backup works" becomes "backups/$again" done 600
  say "== after an idle time of $IDLE s"
  sleep "$IDLE"
  sum=0; for part in web engine caddy; do kb=0; for pid in $(docker top podnest-$part -eo pid | tail -n +2); do kb=$((kb + $(awk '/^Pss:/ { print $2 }' "/proc/$pid/smaps_rollup"))); done; say "        $part: $((kb / 1000)) MB"; sum=$((sum + kb)); done
  check "web, engine and Caddy together stay under 150 MB: $((sum / 1000)) MB" test $sum -lt 153600
  docker logs podnest-engine 2>&1 | grep -E 'WARN|ERROR' | cut -c1-240 | tail -8 >>$log
  if [ -z "$KEEP" ]; then
    check "it uninstalls" podnest-admin uninstall --yes --remove-apps --remove-app-data --remove-podnest-data --remove-backups
    check "and nothing is left" is "$(docker ps -aq --filter label=dev.podnest.managed)$(docker ps -aq --filter name=^podnest-)$(ls -d /opt/podnest /var/lib/podnest 2>/dev/null)" ""
  fi
  next end; systemctl disable -q podnest-trial podnest-trial-messages
  say "== the end: $(grep -c '  ok  ' $log) passed, $(grep -c '  FAIL  ' $log) failed"
  ;;
esac
