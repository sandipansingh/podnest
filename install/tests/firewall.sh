#!/usr/bin/env bash
# Tests server/podnest-firewall on THIS machine, with real Docker and a private network made of network
# namespaces. It needs root. At the end it removes what it made. It refuses to run where Podnest is installed.
#
#   PODNEST_THROWAWAY=yes install/tests/firewall.sh
set -uo pipefail
[ "${PODNEST_THROWAWAY:-}" = yes ] || { echo "Set PODNEST_THROWAWAY=yes on a machine you can throw away."; exit 2; }
[ ! -e /opt/podnest ] && [ ! -e /var/lib/podnest ] || { echo "Podnest is already here. Refusing."; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
firewall=$(dirname "$here")/server/podnest-firewall
image=busybox:1.37 passed=0 failed=0 work=$(mktemp -d)
export PODNEST_FIREWALL_OLD=$work/old-bridges PODNEST_FIREWALL_UNITS=$work/units PODNEST_FIREWALL_SWARM=$work/swarm-bridge

check() {
  local what=$1; shift
  if "$@" >"$work/check" 2>&1; then passed=$((passed + 1)); echo "  ok    $what"
  else failed=$((failed + 1)); echo "  FAIL  $what"; sed 's/^/          /' "$work/check" | tail -8; fi
}
no() { ! "$@"; }
is() { [ "$1" = "$2" ] || { echo "got: $1"; echo "expected: $2"; return 1; }; }

cleanup() {
  "$firewall" remove
  docker ps -aq --filter label=podnest-firewall-test | xargs -r docker rm -f
  docker network ls -q --filter label=podnest-firewall-test | xargs -r docker network rm
  # shellcheck disable=SC2046
  kill $(jobs -p)
  ip netns del pn-lan; ip netns del pn-meta; ip link del pn-lan0; ip link del pn-meta0; ip addr del 192.0.2.2/32 dev lo
  rm -rf "$work"
} >/dev/null 2>&1
trap cleanup EXIT

machine() { # name, our address, its address: another machine, connected to this one
  ip netns add "pn-$1"
  ip link add "pn-${1}0" type veth peer name e0 netns "pn-$1"
  ip addr add "$2/24" dev "pn-${1}0"; ip link set "pn-${1}0" up
  ip -n "pn-$1" addr add "$3/24" dev e0; ip -n "pn-$1" link set e0 up; ip -n "pn-$1" link set lo up
  ip -n "pn-$1" route add default via "$2"
}
network() { # name, bridge, range
  docker network create --label podnest-firewall-test --label dev.podnest.managed=true --subnet "$3" \
    ${2:+-o com.docker.network.bridge.name=$2} "$1" >/dev/null || exit 2
}
web() { # name, network, options of docker run...
  docker run -d --name "$1" --label podnest-firewall-test --network "$2" "${@:3}" $image \
    sh -c 'mkdir /www; echo hi >/www/index.html; exec httpd -f -p 8080 -h /www' >/dev/null || exit 2
}
from() { docker exec "$1" wget -q -T 2 -O- "http://$2/"; }
lan() { ip netns exec pn-lan curl -fsS -m 3 -o /dev/null "http://$1/"; }

docker info >/dev/null 2>&1 || { echo "Docker is not running."; exit 2; }
sysctl -qw net.ipv4.ip_forward=1
echo hi >"$work/index.html"
machine lan 10.50.0.1 10.50.0.2
ip -n pn-lan addr add 10.211.200.5/32 dev e0; ip route add 10.211.200.5/32 dev pn-lan0 # an address like those of apps
machine meta 169.254.169.1 169.254.169.254
ip addr add 192.0.2.2/32 dev lo # stands for the public address
for name in lan meta; do ip netns exec "pn-$name" python3 -m http.server --bind 0.0.0.0 -d "$work" 9000 >/dev/null 2>&1 & done
# The server's own program. SSH stands on a port like this one.
python3 -m http.server --bind 0.0.0.0 -d "$work" 9022 >/dev/null 2>&1 &

network pn-other podnest-x500 10.211.125.0/26
network pn-second podnest-x501 10.211.125.64/26
network pn-first podnest-l1000 10.211.250.0/26
network pn-old "" 10.211.125.128/26
network pn-tunnel "" 10.210.250.0/29 # Cloudflare Tunnel's, which engine gives no bridge name
web pn-app-other pn-other
web pn-app-first pn-first
web pn-app-old pn-old
web pn-friend pn-other
web pn-tunnel-end pn-tunnel
web pn-tunnel-caddy pn-tunnel
web pn-app-second pn-second -p 192.0.2.2:7000:8080 -p 10.50.0.1:7002:8080 -p 192.0.2.2:80:8080
second=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' pn-app-second)
sleep 1

echo "== without the rules"
for target in 169.254.169.254:9000 10.50.0.2:9000 10.211.200.5:9000 10.50.0.1:9022; do check "an app reaches $target, so this test can find a hole" from pn-app-other $target; done

rules_hold() {
  local app
  for app in other old first; do
    check "$app: not the cloud's keys" no from pn-app-$app 169.254.169.254:9000
    check "$app: not the server's programs, on its private address" no from pn-app-$app 10.50.0.1:9022
    check "$app: nor on its public one" no from pn-app-$app 192.0.2.2:9022
    check "$app: nor through the gateway" no from pn-app-$app "$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.Gateway}}{{end}}' pn-app-$app):9022"
    check "$app: not an app of another project" no from pn-app-$app "$second:8080"
    check "$app: not a port that is open only to the private network" no from pn-app-$app 10.50.0.1:7002
    check "$app: a port that is open to everyone" from pn-app-$app 192.0.2.2:7000
    check "$app: a site on this server" from pn-app-$app 192.0.2.2:80
  done
  check "other: not the private network" no from pn-app-other 10.50.0.2:9000
  check "other: also not where it uses addresses like those of apps" no from pn-app-other 10.211.200.5:9000
  check "old: not the private network" no from pn-app-old 10.50.0.2:9000
  check "first: the private network" from pn-app-first 10.50.0.2:9000
  check "an app reaches the others in its project, by name" from pn-app-other pn-friend:8080
  check "a tunnel reaches Caddy" from pn-tunnel-end pn-tunnel-caddy:8080
  check "the private network still reaches the server's programs, such as SSH" lan 10.50.0.1:9022
  check "and published ports" lan 10.50.0.1:7002
  check "and sites" lan 192.0.2.2:80
}

echo "== with the rules"
check "sets the rules, and finds networks from before" "$firewall" find-old
rules_hold
before=$(iptables -t mangle -S)
check "a second time changes nothing" "$firewall"
check "really" is "$(iptables -t mangle -S)" "$before"
check "only packets from networks of apps go through them" is \
  "$(iptables -t mangle -S | grep -- '-j PODNEST-\(OUT\|HOST\)' | grep -vcE -- '-i (podnest-\+|br-[0-9a-f]{12}) ')" 0

check "says so when Docker does not answer" no env DOCKER_HOST=unix:///nowhere "$firewall" find-old
check "and still knows the networks from before" test -s "$PODNEST_FIREWALL_OLD"

# A network that is deleted after it was listed: this docker lists one more that is not there.
mkdir "$work/race"
cat >"$work/race/docker" <<EOF
#!/bin/sh
$(command -v docker) "\$@" || exit
[ "\$1 \$2" != "network ls" ] || [ ! -s $work/race/times ] || { echo 0123456789ab; sed -i 1d $work/race/times; }
EOF
chmod +x "$work/race/docker"
known=$(cat "$PODNEST_FIREWALL_OLD")
echo 1 >"$work/race/times"; : >"$PODNEST_FIREWALL_OLD"
check "a network that goes away meanwhile does not stop it" env PATH="$work/race:$PATH" "$firewall" find-old
check "and hides none of the others" is "$(cat "$PODNEST_FIREWALL_OLD")" "$known"
seq 9 >"$work/race/times"
check "says so when it never gets an answer for all" no env PATH="$work/race:$PATH" "$firewall" find-old
check "and leaves none out" is "$(cat "$PODNEST_FIREWALL_OLD")" "$known"
check "nor changes the rules" is "$(iptables -t mangle -S)" "$before"

echo "== another program throws them away"
iptables -t mangle -F
check "apps get through" from pn-app-other 10.50.0.2:9000
check "the timer puts them back" "$firewall"
check "also for networks from before" no from pn-app-old 10.50.0.2:9000
check "the same as before" is "$(iptables -t mangle -S | sort)" "$(echo "$before" | sort)"

echo "== Docker Swarm"
# A network with the name of the one through which every container of a Swarm goes out.
network pn-swarm docker_gwbridge 10.211.125.192/26
web pn-app-swarm pn-swarm
check "its containers are left alone at first" from pn-app-swarm 10.50.0.2:9000
check "covers them too" "$firewall" swarm
swarm_holds() {
  check "swarm: not the cloud's keys" no from pn-app-swarm 169.254.169.254:9000
  check "swarm: not the private network" no from pn-app-swarm 10.50.0.2:9000
  check "swarm: not the server's programs" no from pn-app-swarm 10.50.0.1:9022
  check "swarm: a site on this server" from pn-app-swarm 192.0.2.2:80
}
swarm_holds
check "the timer knows it" "$firewall"
check "and an update of Podnest" "$firewall" find-old
swarm_holds
check "leaves them alone again" "$firewall" no-swarm
check "really" from pn-app-swarm 10.50.0.2:9000
check "the others are still covered" no from pn-app-other 10.50.0.2:9000
check "the same rules as before" is "$(iptables -t mangle -S | sort)" "$(echo "$before" | sort)"

echo "== DNS"
cp /etc/resolv.conf "$work/resolv"
mounted=$work/resolv.new; printf 'nameserver 10.50.0.2\nnameserver 127.0.0.53\nnameserver fe80::1\nnameserver 1.2.3.4;reboot\n' >"$mounted"
unshare -m sh -c "mount --bind $mounted /etc/resolv.conf && $firewall"
check "the server's DNS server may be asked, even if it is in the private network" is "$(iptables -t mangle -S PODNEST-OUT | grep -c -- '-d 10.50.0.2/32 .*--dport 53 -j RETURN')" 2
check "but nothing else on it" no from pn-app-other 10.50.0.2:9000
check "nonsense in the file does no harm" is "$(iptables -t mangle -S | grep -c -e 127.0.0.53 -e 1.2.3.4)" 0
"$firewall"

echo "== a network card that takes smaller packets"
# As in many clouds and behind a VPN. Larger packets from outside are lost, and nobody is told.
head -c 300000 /dev/zero >"$work/big"
ip link set pn-lan0 mtu 1400; ip -n pn-lan link set e0 gso_max_segs 1
big() { docker exec pn-app-first wget -q -T 4 -O /dev/null http://10.50.0.2:9000/big; }
size() { iptables -t mangle -S FORWARD | grep -- '-j TCPMSS' | sed 's/^-A //'; }
# shellcheck disable=SC2046
iptables -t mangle -D FORWARD $(size | cut -d' ' -f2-)
check "without the rule a large answer never arrives" no big
"$firewall"
check "with it, it does" big
check "the rule is there once" is "$(size | wc -l)" 1
ip link set pn-lan0 mtu 1500; ip -n pn-lan link set e0 gso_max_segs 65535

echo "== IPv6"
# Only the rules: many test machines have no IPv6 at all.
rules6=$(ip6tables -t mangle -S)
check "apps get nothing out over IPv6" is "$(echo "$rules6" | grep -e '^-A PODNEST-OUT' | tail -1)" "-A PODNEST-OUT -j DROP"
check "and do not reach the server" is "$(echo "$rules6" | grep -e '^-A PODNEST-HOST')" "-A PODNEST-HOST -j DROP"
check "in the networks of before too" is "$(echo "$rules6" | grep -cE -- '^-A (FORWARD|INPUT) -i (podnest-\+|br-[0-9a-f]{12}) -j PODNEST-(OUT|HOST)$')" $((2 + 2 * $(wc -l <"$PODNEST_FIREWALL_OLD")))
check "nothing else goes through them" is "$(echo "$rules6" | grep -- '-j PODNEST' | grep -vcE -- '-i (podnest-\+|br-[0-9a-f]{12}) ')" 0

echo "== remove"
iptables -t mangle -A INPUT -s 203.0.113.9 -j ACCEPT
# As two runs at the same moment leave it.
eval "iptables -t mangle -A $(size)"
check "the rule for smaller packets is there twice" is "$(size | wc -l)" 2
mkdir "$work/bin" "$work/units"; cp "$(dirname "$firewall")"/podnest-firewall.* "$work/units"
printf '#!/bin/sh\necho "$*" >>%s\n' "$work/systemctl" >"$work/bin/systemctl"; chmod +x "$work/bin/systemctl"
check "removes the rules" env PATH="$work/bin:$PATH" "$firewall" remove
check "and what would put them back" is "$(ls "$work/units"; grep -c "disable --now.* podnest-firewall.timer" "$work/systemctl")" 1
check "nothing is left" is "$(for ip in iptables ip6tables; do $ip -t mangle -S; done | grep -ci PODNEST)" 0
check "rules of others stay" iptables -t mangle -D INPUT -s 203.0.113.9 -j ACCEPT
check "removing nothing is fine" "$firewall" remove

echo; echo "$passed passed, $failed failed"; [ "$failed" = 0 ]
