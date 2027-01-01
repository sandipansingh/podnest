#!/usr/bin/env bash
# A real second server: apps, moves, a cut line, a hard restart and a new SSH key. It runs on A, the server where
# real-server.sh ended with KEEP=1, and works on B, a new, empty server. Put it on A only after real-server.sh ended.
#
#   PODNEST_THROWAWAY=yes B=<address of B> KEY=<file with a key for root on B> WIPE=<name of B> ./second-server.sh start
#   ./second-server.sh report        # what it found so far
#   ./second-server.sh start 7 9     # only these steps again. 1 and 2 must have passed before. Same settings in front
#   ./second-server.sh remove        # step 12, when nobody needs B in Podnest any more. Same settings in front
#   ./second-server.sh mend          # gives A its line to B back at once. It also comes back by itself after a while
#
# It takes about 2 hours and goes on when you close the connection. Everything on B may be lost: the power is cut,
# and its SSH key is changed. Nothing that was on A before is changed.
# second-server-play/play.sh plays both servers on one machine, to try this script.
# ROWS is the size of the database that moves: 6000000 rows are about 1 GB.
set -uo pipefail
trial=/root/podnest-trial dir=/root/podnest-second log=/root/podnest-second/report.txt
self=$(readlink -f "$0")
mend() { # takes away only what cut_off() put there, and its timer, which would end a later cut too early
  local rule
  systemctl stop 'podnest-second-mend-*.timer' 2>/dev/null
  while read -r rule; do [ -z "$rule" ] || eval "iptables -w -t raw -D $rule"; done < <(iptables -w -t raw -S | grep podnest-second-cut | sed 's/^-A //')
}
case ${1:-} in
  report) cat $log; exit ;;
  mend) mend; exit ;;
  start | remove | run) ;;
  *) sed -n '2,15s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac

stop() { echo "$1 Nothing was changed."; exit 2; }
[ "$(id -u)" = 0 ] || stop "Run it as root."
[ -z "$(ls -A /srv 2>/dev/null)" ] || stop "This server holds something to keep, so it is not one for this test."
[ -s $trial/api-key ] && [ -s $trial/choices ] || stop "real-server.sh did not run here with KEEP=1."
[ "$(cat $trial/phase)" = end ] || stop "real-server.sh has not ended yet."

if [ "$1" != run ]; then
  [ "${PODNEST_THROWAWAY:-}" = yes ] || stop "Set PODNEST_THROWAWAY=yes if both servers can be thrown away."
  [ -n "${B:-}" ] && [ -s "${KEY:-}" ] || stop "Set B to the address of the second server, and KEY to the file with a key for root there."
  [[ $B =~ ^[0-9]+(\.[0-9]+){3}$ ]] || stop "B must be an IPv4 address."
  ! systemctl -q is-active podnest-second || stop "It runs already."
  mkdir -p $dir/ssh
  there=(ssh -n -i "$KEY" -o IdentitiesOnly=yes -o UserKnownHostsFile=$dir/known -o StrictHostKeyChecking=accept-new -o ConnectTimeout=15 -o BatchMode=yes "root@$B")
  name=$("${there[@]}" hostname) || stop "B does not let the key in."
  [ "$(cat /etc/machine-id)" != "$("${there[@]}" cat /etc/machine-id)" ] || stop "B is this server."
  [ "${WIPE:-}" = "$name" ] || stop "Everything on B may be lost. If that is right, add in front: WIPE=$name"
  if [ "$(sed -n 's/^B=//p' $dir/b 2>/dev/null)" != "$B" ]; then # the first time with this B
    "${there[@]}" 'test ! -e /opt/podnest -a ! -e /var/lib/podnest && test -z "$(ls -A /srv 2>/dev/null)" && { ! command -v docker >/dev/null || test -z "$(docker ps -aq)$(docker volume ls -q)"; }' ||
      stop "B is not empty: it has Podnest, or containers, or something to keep."
    rm -f $dir/saved # the server and the apps of another B
  fi
  { echo "B=$B"; printf 'KEY=%q\n' "$(readlink -f "$KEY")"; echo "ROWS=${ROWS:-6000000}"; echo "AWAY=${AWAY:-300}"; printf 'name=%q\n' "$name"; } >$dir/b
  steps=(1 2 3 4 5 6 7 8 9 10 11); [ $# = 1 ] || steps=("${@:2}"); [ "$1" != remove ] || steps=(12)
  cp "$self" $dir/run.sh
  systemctl reset-failed podnest-second 2>/dev/null
  systemd-run -q --unit=podnest-second -p StandardOutput=append:$dir/output.txt -p StandardError=append:$dir/output.txt /bin/bash $dir/run.sh run "${steps[@]}"
  echo "It runs now. Look with: $self report"
  exit
fi

# real-server.sh names its own things there, such as site, orders and store. So none of these names is used below.
. $trial/choices; . $dir/b; touch $dir/saved; . $dir/saved
dashes=${B//./-}
trusted="with a certificate that is trusted"; [ "$TLS" != internal ] || trusted="over HTTPS, and nobody checked its certificate"
setting() { sed -n "s/^$1=//p" /opt/podnest/.env; }
domain=$(setting PODNEST_DASHBOARD_DOMAIN) apps=$(setting PODNEST_APPS_DOMAIN)
# The report may be shown to others, so it holds no address and no name of the two servers.
write() { sed -uE "s/$domain/<dashboard>/g; s/$apps/<apps>/g; s/[0-9]{1,3}([.-][0-9]{1,3}){3}/<address>/g; s/\b($(hostname)|$name)\b/<server>/g" | tee -a $log; }
say() { echo "$(date +%T) $*" | write; }
check() { local what=$1; shift
  if "$@" >$dir/check 2>&1; then say "  ok    $what"; else say "  FAIL  $what"; cut -c1-400 $dir/check | tail -12 | sed 's/^/                  /' | write; return 1; fi; }
is() { [ "$1" = "$2" ] || { echo "got: $1"; echo "expected: $2"; return 1; }; }
keep() { declare -p "$1" >>$dir/saved; }
# The public way in, with the certificate checked. Only played servers have no real one.
get() { # address, name, more
  if [ "$TLS" = internal ]; then curl -ksS -m 20 --noproxy "$2" --resolve "$2:443:$1" "${@:3}"; else curl -sS -m 20 "${@:3}"; fi; }
call() { get 127.0.0.1 "$domain" -H @$dir/header -w '\n%{http_code}\n' -X "$1" ${3:+-H 'Content-Type: application/json' -d "$3"} "https://$domain/api/v1$2"; }
ok() { call "$@" >$dir/answer 2>&1; grep -qE '^2..$' $dir/answer || { cat $dir/answer; return 1; }; }
refused() { call "$@" >$dir/answer 2>&1; if grep -qE '^4..$' $dir/answer; then return; fi; cat $dir/answer; return 1; }
(umask 077; echo "Authorization: Bearer $(cat $trial/api-key)" >$dir/header)
id() { grep -oE "\"id\":\"$1_[^\"]*\"" | head -n 1 | cut -d'"' -f4; }
field() { sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p" | head -n 1; }
# One open connection for all, so that looking is quick.
on() { # A or B, command
  if [ "$1" = A ]; then bash -c "$2"; else
    ssh -n -i "$KEY" -o IdentitiesOnly=yes -o UserKnownHostsFile=$dir/known -o StrictHostKeyChecking=accept-new -o ConnectTimeout=10 -o BatchMode=yes \
      -o ServerAliveInterval=5 -o ServerAliveCountMax=3 -o ControlMaster=auto -o ControlPersist=60 -o "ControlPath=$dir/ssh/%C" "root@$B" "$2"; fi; }
becomes() { # what is right, seconds, command
  local now i; for i in $(seq "$2"); do now=$("${@:3}" 2>&1); [ "$now" = "$1" ] && return; sleep 1; done; echo "got: $now"; echo "expected: $1"; return 1; }
page() { get "$1" "$2" "https://$2/" 2>&1; }
at_b() { echo "$1.$dashes.sslip.io"; }
server() { call GET "/servers/$second" | field status; }
deploy() { call POST "/services/$1/deploys" '{}' | tee $dir/answer | id dep; }
deploy_state() { call GET "/deploys/$1" | field state; }
word() { # service, new word
  local item; item=$(call GET "/services/$1/env-vars" | grep -oE '"id":"[^"]*"' | head -n 1 | cut -d'"' -f4)
  if [ -n "$item" ]; then ok PATCH "/services/$1/env-vars/$item" "{\"value\":\"$2\"}"; else ok POST "/services/$1/env-vars" "{\"name\":\"WORD\",\"value\":\"$2\"}"; fi; }
new_service() { # name of the variable that keeps its ID, text of the order. It is not made twice
  [ -z "${!1:-}" ] || return 0
  printf -v "$1" %s "$(call POST /services "{\"environment_id\":\"$environment\",$2}" | tee $dir/answer | id svc)"
  [ -n "${!1}" ] || { cat $dir/answer; return 1; }; keep "$1"; }
runs() { # A or B, service: how many of its containers run there
  on "$1" "docker ps -q --filter label=dev.podnest.service=$2 | wc -l"; }
name_of() { echo "$(call GET "/services/$1" | field slug).$apps"; } # its address on A
place() { call GET "/services/$1" | field server_id; }
move() { # service, server, hours that the old server goes on
  ok POST "/services/$1/move" "{\"server_id\":\"$2\",\"old_server_hours\":$3}" || return
  local i; for i in $(seq "${4:-1800}"); do
    call GET "/services/$1/move" >$dir/moving
    if grep -q '"state":"failed"' $dir/moving; then cat $dir/moving; return 1; fi
    grep -q '"state":"moving"' $dir/moving || { is "$(place "$1")" "$2"; return; }
    sleep 1; done; echo "It did not end."; cat $dir/moving; return 1; }
messages() { grep -c "\"event\":\"$1\"" $trial/messages 2>/dev/null; }

cut_off() { # A hears and tells B nothing, also over open connections. Other ways into both servers stay open
  systemd-run -q --on-active=$((AWAY + 600)) --unit="podnest-second-mend-$(date +%s)" /bin/bash $dir/run.sh mend
  ssh -o "ControlPath=$dir/ssh/%C" -O exit "root@$B" 2>/dev/null
  iptables -w -t raw -I PREROUTING -s "$B" -m comment --comment podnest-second-cut -j DROP
  iptables -w -t raw -I PREROUTING -d "$B" -m comment --comment podnest-second-cut -j DROP
  iptables -w -t raw -I OUTPUT -d "$B" -m comment --comment podnest-second-cut -j DROP
  say "        A cannot reach B from now on"; }
joined() {
  check "the line was cut until now" is "$(iptables -w -t raw -S | grep -c podnest-second-cut)" 3
  mend; say "        A can reach B again"; }

cat >$dir/visit.py <<'T'
# visit.py ADDRESS NAME TIMES-A-SECOND FILE TLS: visits a page until it is stopped. Each visit is a new connection.
import http.client, signal, socket, ssl, sys, threading, time
address, name, often, out, tls = sys.argv[1:]
context = ssl.create_default_context()
if tls == "internal": context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
lines, going, lock, all_visits = open(out, "w", buffering=1), True, threading.Lock(), []
def stop(*_):
    global going
    going = False
signal.signal(signal.SIGTERM, stop)
def visit():
    start = time.time()
    try:
        plain = socket.create_connection((address, 443), 10)
        link = http.client.HTTPSConnection(name, timeout=10)
        link.sock = context.wrap_socket(plain, server_hostname=name)
        link.request("GET", "/"); answer = link.getresponse()
        text = f"{answer.status} {answer.read(60).decode(errors='replace').strip()!r}"; link.close()
    except Exception as error: text = f"none {type(error).__name__}: {error}"
    with lock: lines.write(f"{start:.3f} {time.time() - start:.3f} {text}\n")
next_one = time.time()
while going:
    one = threading.Thread(target=visit); one.start(); all_visits.append(one)
    next_one += 1 / float(often); time.sleep(max(0, next_one - time.time()))
    if len(all_visits) > 2000: all_visits = [one for one in all_visits if one.is_alive()]
for one in all_visits: one.join()
T
visit() { python3 $dir/visit.py "$1" "$2" 20 $dir/visits "$TLS" & visitor=$!; } # address, name
visits_end() { kill $visitor; wait $visitor 2>/dev/null
  say "        $(awk '{ n++; if ($3 != 200) lost++; if ($2 > slow) slow = $2 } END { printf "%d visits, %d lost, the slowest took %.1f s", n, lost, slow }' $dir/visits)"; }
lost() { awk -v from="${1:-0}" '$1 >= from && $3 != 200' $dir/visits | head -n "${2:-5}"; }
none_lost() { local bad; bad=$(lost "${1:-0}"); [ -s $dir/visits ] && [ -z "$bad" ] || { echo "$bad"; return 1; }; }

sql() { on "$1" "docker exec \$(docker ps -q --filter label=dev.podnest.service=$stored | head -n 1) psql -h 127.0.0.1 -U app -d app -tAc \"$2\""; }
rows() { sql "$1" "select count(*), sum(hashtext(text)::bigint) from large"; }
watch_store() { # until the move ends: how long nobody could ask the database. New and old place are both asked
  local last=0 now longest=0 from=$1 to=$2
  while [ -e $dir/watching ]; do
    if [ "$(sql "$from" 'select 1' 2>/dev/null)" = 1 ] || [ "$(sql "$to" 'select 1' 2>/dev/null)" = 1 ]; then
      now=$(date +%s); [ $last = 0 ] || [ $((now - last)) -le $longest ] || longest=$((now - last)); last=$now; fi
    sleep 0.5; done
  echo "$longest" >$dir/offline; }
move_store() { # from, to, ID of the server
  touch $dir/watching; watch_store "$1" "$2" & local watcher=$! start; start=$(date +%s)
  check "the database moves from $1 to $2" move "$stored" "$3" 0
  sleep 3; rm $dir/watching; wait $watcher
  say "        it took $(($(date +%s) - start - 3)) s, and the database was offline for about $(cat $dir/offline) s"
  check "it has the same rows and the same checksum" becomes "$before" 60 rows "$2"
  check "it runs only on $2" is "$(runs "$1" "$stored") $(runs "$2" "$stored")" "0 1"; }
of_store_on_b() { on B "{ docker ps -aq --filter label=dev.podnest.service=$stored; docker volume ls -q | grep -xF '$volume'; } | wc -l"; }

step_1() { say "== 1 Add B to Podnest"
  say "        B is $(on B '. /etc/os-release; echo "$PRETTY_NAME, $(uname -m), $(nproc) processors, $(awk "/^MemTotal/ { print int(\$2 / 1024) }" /proc/meminfo) MB of memory"')"
  say "        a packet from A to B and back takes $(ping -c 5 -q "$B" 2>/dev/null | sed -n 's|.* = [^/]*/\([^/]*\)/.*|\1|p') ms"
  if [ -z "${second:-}" ]; then second=$(call POST /servers "{\"name\":\"B\",\"host\":\"$B\"}" | tee $dir/answer | id srv); keep second; fi
  check "Podnest makes a key for it" test -n "$second"
  call GET "/servers/$second" | field public_key >$dir/public
  check "B lets this key in" ssh -i "$KEY" -o IdentitiesOnly=yes -o UserKnownHostsFile=$dir/known -o BatchMode=yes "root@$B" 'mkdir -p -m 700 .ssh; { echo; cat; } >>.ssh/authorized_keys' <$dir/public
  local start; start=$(date +%s)
  check "a check is ordered" ok POST "/servers/$second/check"
  check "B is online" becomes online 900 server
  say "        that took $(($(date +%s) - start)) s"; call GET "/servers/$second" | grep -o '"problem":"[^"]*"' | write
  check "Podnest shows the SSH key that B really has" is "$(call GET "/servers/$second" | field fingerprint)" "$(on B 'for key in /etc/ssh/ssh_host_*_key.pub; do ssh-keygen -lf $key; done' | grep -F "$(call GET "/servers/$second" | field fingerprint)" | awk '{ print $2; exit }')"
  check "Docker runs on B: $(on B 'docker version -f "{{.Server.Version}}"' 2>&1)" on B 'docker ps'
  check "Caddy runs on B" is "$(on B 'docker inspect -f "{{.State.Running}}" podnest-caddy' 2>&1)" true
  check "the firewall of B is on, also after a restart" on B 'systemctl is-enabled podnest-firewall && [ "$(iptables -t mangle -S | grep -c PODNEST)" -gt 10 ]'; }

start_command='"start_command":"sh -c \"caddy respond --listen :8080 $WORD\""'
step_2() { say "== 2 A ready-made image and an app that A builds, both on B"
  check "the first app is made" new_service ready "\"kind\":\"app\",\"name\":\"Ready\",\"server_id\":\"$second\",\"source\":{\"kind\":\"image\",\"repo\":\"caddy:2.11.9-alpine\"},\"settings\":{\"port\":8080,$start_command}"
  check "the second too" new_service built "\"kind\":\"app\",\"name\":\"Built\",\"server_id\":\"$second\",\"dockerfile\":\"FROM caddy:2.11.9-alpine\\nRUN head -c 50000000 /dev/urandom >/large\\n\",\"settings\":{\"port\":8080,$start_command}"
  local one; for one in ready built; do
    word "${!one}" one; ok POST "/services/${!one}/domains" "{\"host\":\"$(at_b $one)\"}"; deploy "${!one}" >/dev/null; done
  check "the ready-made image answers on B, $trusted" becomes one 300 page "$B" "$(at_b ready)"
  check "the app that A built does too" becomes one 300 page "$B" "$(at_b built)"
  check "both run on B and not on A" is "$(runs A $ready)$(runs A $built) $(runs B $ready)$(runs B $built)" "00 11"
  check "nothing was built on B" is "$(on B 'docker ps -aq --filter name=podnest-buildkit | wc -l')" 0
  check "apps on B cannot reach B's own SSH" is "$(for port in 443 22; do on B "docker exec \$(docker ps -q --filter label=dev.podnest.service=$ready) nc -w 3 -z $B $port && echo open || echo closed"; done | tr '\n' ' ')" "open closed "; }

step_3() { say "== 3 A new version on B, with visitors"
  local now; now=$(page "$B" "$(at_b ready)")
  word "$ready" "new$now"; visit "$B" "$(at_b ready)"; sleep 3
  check "the new version is ordered" test -n "$(deploy "$ready")"
  check "visitors see the new version" becomes "new$now" 300 page "$B" "$(at_b ready)"
  sleep 20; visits_end; check "no visit was lost" none_lost; }

step_4() { say "== 4 The built app moves from B to A and back, with visitors"
  local now free; now=$(page "$B" "$(at_b built)") free=$(name_of "$built")
  visit "$B" "$(at_b built)"; sleep 3
  check "it moves from B to A" move "$built" srv_local 1
  sleep 10; visits_end; check "no visitor of B was lost" none_lost
  check "it answers on A, $trusted" becomes "$now" 240 page 127.0.0.1 "$free"
  check "B still serves those who come there" is "$(page "$B" "$(at_b built)")" "$now"
  visit 127.0.0.1 "$free"; sleep 3
  check "it moves back from A to B" move "$built" "$second" 1
  sleep 10; visits_end; check "no visitor of A was lost" none_lost
  check "it answers on B" becomes "$now" 120 page "$B" "$(at_b built)"; }

step_5() { say "== 5 A database with $ROWS rows moves from A to B and back"
  check "the database is made on A" new_service stored '"kind":"database","name":"Store","database":{"engine":"postgres","version":"17"}'
  check "it runs" becomes 1 300 sql A 'select 1' || return
  if [ "$(sql A "select count(*) from large" 2>/dev/null)" != "$ROWS" ]; then
    sql A "drop table if exists large" >/dev/null 2>&1
    sql A "create table large as select n, md5(n::text) || md5((n + 1)::text) || md5((n + 2)::text) as text from generate_series(1, $ROWS) n" >/dev/null; fi
  before=$(rows A) volume=$(on A "docker inspect -f '{{range .Mounts}}{{.Name}}{{end}}' \$(docker ps -q --filter label=dev.podnest.service=$stored)"); keep before; keep volume
  say "        its size is $(sql A "select pg_size_pretty(pg_database_size('app'))")"
  move_store A B "$second"
  check "nothing of it stays on A" becomes 0 240 on A "docker volume ls -q | grep -cxF '$volume'"
  move_store B A srv_local; }

step_6() { say "== 6 The same move, but the line is cut in the middle of the copy"
  check "the database is on A, with all its rows" becomes "${before:-the rows of step 5}" 60 rows A || return
  becomes 0 240 of_store_on_b >/dev/null
  move "$stored" "$second" 0 1500 >$dir/moved 2>&1 & local mover=$! i size
  for i in $(seq 600); do # the copy runs when the new volume holds something
    size=$(on B "du -sm \"/var/lib/docker/volumes/$volume\" 2>/dev/null | cut -f1"); [ "${size:-0}" -ge "${CUT_AT:-100}" ] && break; kill -0 $mover 2>/dev/null || break; sleep 0.3; done
  say "        B has ${size:-0} MB of the copy"; cut_off; local at; at=$(date +%s)
  check "the database is back on A with all its rows, while B is away" becomes "$before" 420 rows A
  say "        that took $(($(date +%s) - at)) s after the cut. The database was offline all that time"
  wait $mover; say "        Podnest says: $(field error <$dir/moving)"
  check "the move failed, and says so" grep -q '"state":"failed"' $dir/moving
  check "the database belongs to A" is "$(place "$stored")" srv_local
  joined
  check "B is online again" becomes online 300 server
  check "nothing of it stays on B" becomes 0 420 of_store_on_b; }

step_7() { say "== 7 One app on both servers"
  check "the app is made on A" new_service both '"kind":"app","name":"Both","source":{"kind":"image","repo":"caddy:2.11.9-alpine"},"settings":{"port":8080,"start_command":"sh -c \"caddy respond --listen :8080 $(hostname)\""}'
  deploy "$both" >/dev/null
  check "it runs on A" becomes 1 240 runs A "$both"
  check "it gets B too" ok PUT "/services/$both/servers" "{\"server_ids\":[\"$second\"]}"
  copy() { call GET "/services/$both/servers" | field state; }
  check "its copy on B runs" becomes running 300 copy
  voices() { awk '$3 == 200 { print $4 }' $dir/visits | sort | uniq -c | awk '{ printf "%s%d", (NR > 1 ? " and " : ""), $1 } END { print "" }'; }
  local free; free=$(name_of "$both")
  becomes 200 120 get 127.0.0.1 "$free" -o /dev/null -w '%{http_code}' "https://$free/" >/dev/null
  visit 127.0.0.1 "$free"; sleep 15; visits_end; say "        the copies answered $(voices) visits"
  check "both copies answer" grep -q and <(voices)
  check "no visit was lost" none_lost
  visit 127.0.0.1 "$free"; sleep 5; local at; at=$(date +%s.%N); cut_off; sleep 60; visits_end
  say "        the last visit that was lost began $(lost 0 99999 | awk -v at="$at" '{ last = $1 - at } END { printf "%.1f", last }') s after the cut"
  check "from 10 s after the cut on, no visit was lost" none_lost "$(awk -v at="$at" 'BEGIN { printf "%.3f", at + 10 }')"
  check "Podnest says that the copy on B is away" becomes away 120 copy
  joined
  check "the copy on B takes part again" becomes running 300 copy
  visit 127.0.0.1 "$free"; sleep 15; visits_end; say "        the copies answered $(voices) visits"
  check "both copies answer again" grep -q and <(voices)
  check "the app goes back to one server" ok PUT "/services/$both/servers" '{"server_ids":[]}'
  check "it is gone from B" becomes 0 300 runs B "$both"; }

step_8() { say "== 8 B builds an app for A"
  check "the app is made on A" new_service elsewhere '"kind":"app","name":"Elsewhere","dockerfile":"FROM caddy:2.11.9-alpine\nRUN echo built >/built\nCMD [\"caddy\", \"respond\", \"--listen\", \":8080\", \"elsewhere\"]\n","settings":{"port":8080,"build_on":"build_server"}'
  local new; new=$(deploy "$elsewhere")
  check "its deploy is done" becomes ready 600 deploy_state "$new"
  check "B built it" grep -qF "B builds this version" <(call GET "/deploys/$new/logs" 2>&1)
  check "it runs on A" is "$(runs A $elsewhere) $(runs B $elsewhere)" "1 0"
  check "and visitors see it" becomes elsewhere 120 page 127.0.0.1 "$(name_of "$elsewhere")"; }

step_9() { say "== 9 B is away for $AWAY s"
  local lost_before back_before; lost_before=$(messages server.lost) back_before=$(messages server.back)
  # A cannot look at B now, so B visits its own app.
  ssh -i "$KEY" -o IdentitiesOnly=yes -o UserKnownHostsFile=$dir/known -o BatchMode=yes "root@$B" 'command -v python3 >/dev/null || { apt-get update -q; DEBIAN_FRONTEND=noninteractive apt-get install -yq --no-install-recommends python3; } >/dev/null 2>&1; cat >/tmp/visit.py' <$dir/visit.py
  on B "systemctl reset-failed podnest-visitor 2>/dev/null; systemd-run -q --unit=podnest-visitor python3 /tmp/visit.py $B $(at_b ready) 5 /tmp/visits $TLS"
  visit 127.0.0.1 "site.$apps"; cut_off; local start; start=$(date +%s)
  check "Podnest notices that B is away" becomes offline 240 server
  say "        after $(($(date +%s) - start)) s"
  while [ $(($(date +%s) - start)) -lt "$AWAY" ]; do sleep 1; done
  joined; visits_end; check "no visitor of A noticed" none_lost
  check "B is online again" becomes online 240 server; sleep 90
  on B 'systemctl stop podnest-visitor; cat /tmp/visits' >$dir/visits
  say "        on B: $(wc -l <$dir/visits) visits"; check "no visitor of B noticed" none_lost
  check "one message says that B is away, and one that it is back" is "$(($(messages server.lost) - lost_before)) $(($(messages server.back) - back_before))" "1 1"
  grep -E '"event":"server\.(lost|back)"' $trial/messages | tail -n 2 | grep -o '"text":"[^"]*"' | sed 's/^/                  /' | write; }

step_10() { say "== 10 A hard restart of B, while A cannot help"
  local boot now; boot=$(on B 'cat /proc/sys/kernel/random/boot_id; docker inspect -f "{{.State.StartedAt}}" podnest-caddy' | tr '\n' ' ')
  # How many rules there are when Docker starts.
  on B 'mkdir -p /etc/systemd/system/docker.service.d; printf "[Service]\nExecStartPre=-/bin/sh -c \"iptables -t mangle -S | grep -c PODNEST >/root/rules-at-start\"\n" >/etc/systemd/system/docker.service.d/podnest-second.conf; systemctl daemon-reload; rm -f /root/rules-at-start; sync'
  # A played server shares the kernel of the machine below. There, whoever plays looks for this file.
  on B 'systemd-run -q --on-active=5 sh -c "if systemd-detect-virt -cq; then touch /root/cut; else echo 1 >/proc/sys/kernel/sysrq; echo b >/proc/sysrq-trigger; fi"'
  cut_off; sleep 180; now=$(date +%s); joined
  check "B lets me in again" becomes yes 300 on B 'echo yes'
  check "it did restart" test "$boot" != "$(on B 'cat /proc/sys/kernel/random/boot_id; docker inspect -f "{{.State.StartedAt}}" podnest-caddy' | tr '\n' ' ')"
  say "        apps on B started $(on B "docker inspect -f '{{.State.StartedAt}}' \$(docker ps -q --filter label=dev.podnest.service=$ready) podnest-caddy" | cut -c12-19 | tr '\n' ' ')(UTC). A came back at $(date -u +%T)"
  check "its app was back before A could help" on B "[ \$(date -d \"\$(docker inspect -f '{{.State.StartedAt}}' \$(docker ps -q --filter label=dev.podnest.service=$ready))\" +%s) -lt $now ]"
  check "visitors reach the first app" grep -q one <(page "$B" "$(at_b ready)")
  check "and the second" becomes one 60 page "$B" "$(at_b built)"
  check "the firewall rules are there" on B '[ "$(iptables -t mangle -S | grep -c PODNEST)" -gt 10 ]'
  check "they were there before Docker started" on B 'cat /root/rules-at-start; [ "$(cat /root/rules-at-start)" -gt 10 ]'
  on B 'rm -rf /etc/systemd/system/docker.service.d/podnest-second.conf /root/rules-at-start; systemctl daemon-reload'
  check "B is online again" becomes online 300 server; }

step_11() { say "== 11 B gets another SSH key"
  local real
  # The service is restarted by the system itself, because this connection ends with it.
  on B 'rm -f /etc/ssh/ssh_host_*; ssh-keygen -qA; systemctl restart ssh'; sleep 3
  ssh -o "ControlPath=$dir/ssh/%C" -O exit "root@$B" 2>/dev/null; rm -f $dir/known
  on B "pkill -f '^sshd: root' ; true"; sleep 2; ssh -o "ControlPath=$dir/ssh/%C" -O exit "root@$B" 2>/dev/null
  ok POST "/servers/$second/check"
  problem() { call GET "/servers/$second" | field problem; }
  says_key() { problem | grep -qi key && echo yes; }
  check "Podnest refuses the new key" becomes yes 240 says_key
  say "        it says: $(problem)"
  check "B counts as away" becomes offline 300 server
  check "another fingerprint than the real one is refused" refused_or_useless
  real=$(on B 'for key in /etc/ssh/ssh_host_*_key.pub; do ssh-keygen -lf $key; done' | awk '{ print $2 }' | grep -F "$(problem | grep -oE 'SHA256:[A-Za-z0-9+/]+' | head -n 1)" | head -n 1)
  check "the fingerprint that Podnest names is one that B really has" test -n "$real"
  check "a person agrees to the real one" ok POST "/servers/$second/trust-new-key" "{\"fingerprint\":\"$real\"}"
  ok POST "/servers/$second/check"
  check "B is online again" becomes online 300 server; }
refused_or_useless() { # Podnest then waits for a machine with that key. This B must stay out
  call POST "/servers/$second/trust-new-key" '{"fingerprint":"SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}' >/dev/null
  ok POST "/servers/$second/check"; sleep 45; local now; now=$(server); echo "B is $now"; [ -n "$now" ] && [ "$now" != online ]; }

step_12() { say "== 12 B goes"
  check "B cannot go while an app is there" refused DELETE "/servers/$second"; say "        it says: $(field message <$dir/answer)"
  # Those in the bin still belong to their server for 7 days. So they move to A before.
  [ -z "${ready:-}" ] || check "the first app moves to A" move "$ready" srv_local 0
  [ -z "${built:-}" ] || check "the second too" move "$built" srv_local 0
  gone() { ok DELETE "/servers/$second" >/dev/null && echo yes; }
  check "then B goes" becomes yes 300 gone && rm -f $dir/b $dir/saved
  local one; for one in ${ready:-} ${built:-} ${stored:-} ${both:-} ${elsewhere:-}; do ok DELETE "/services/$one" || true; done
  say "        what stays on B: containers: $(on B 'docker ps -a --format "{{.Names}}"' | tr '\n' ' '), volumes: $(on B 'docker volume ls -q' | wc -l), images: $(on B 'docker images -q' | wc -l), networks: $(on B 'docker network ls --format "{{.Name}}"' | grep podnest | tr '\n' ' '), $(on B 'ls -d /var/lib/podnest* /run/podnest* /usr/local/lib/podnest /etc/systemd/system/podnest* 2>/dev/null' | tr '\n' ' ')and the line in authorized_keys"
  rm -f $dir/known $dir/header; }

mend; systemctl start podnest-trial-messages
for step in "${@:2}"; do
  if [ "$step" != 1 ] && [ -z "${second:-}" ]; then say "Step 1 did not pass, so step $step cannot run"; break; fi
  "step_$step"; mend
done
say "== the end: $(grep -c '  ok  ' $log) passed, $(grep -c '  FAIL  ' $log) failed"
