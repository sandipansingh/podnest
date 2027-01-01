#!/usr/bin/env bash
# Plays two fresh servers and runs second-server.sh on them: A with Podnest, as real-server.sh leaves it with
# KEEP=1, and B, a clean Ubuntu 24.04 with only SSH. Both are containers with systemd, and with full rights on THIS
# machine. So run it only on a machine you can throw away, never in GitHub's checks.
#
#   PODNEST_THROWAWAY=yes ./play.sh up IMAGE     # IMAGE is a Podnest image on this machine, see install/image/build.sh
#   ./play.sh start [steps]                      # the steps of second-server.sh. It waits for the end
#   ./play.sh remove                             # step 12
#   ./play.sh down                               # takes both servers away
#
# A machine behind a proxy: HTTPS_PROXY is its address, and PLAYED_CA a file with the certificate it uses.
# Shorter than on real servers: ROWS, AWAY and CUT_AT, see second-server.sh.
#
# It cannot show: a certificate that browsers trust, a disk that loses power, the way between two cities, and another
# processor.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
network=podnest-two gate=5.6.7.1 a=5.6.7.7 b=5.6.7.8 state=/tmp/podnest-two
A() { docker exec two-a "$@"; }
B() { docker exec two-b "$@"; }
fail() { echo "$1" >&2; exit 1; }

up() { # waits until systemd has started everything
  local i; for i in $(seq 90); do
    case $(docker exec "$1" systemctl is-system-running 2>/dev/null) in running | degraded) return ;; esac; sleep 1; done
  docker logs --tail 20 "$1"; fail "$1 did not start."; }

server() { # name, address
  docker run -d --name "$1" --hostname "$1" --privileged --network $network --ip "$2" --tmpfs /run --tmpfs /run/lock \
    -v /var/lib/docker -v /var/lib/containerd -v $state/resolv.conf:/etc/resolv.conf:ro two-server >/dev/null && up "$1"; }

watch() { # B asks for its power cut with the file /root/cut. A real server cuts its own
  while sleep 1; do docker exec two-b test -e /root/cut 2>/dev/null || continue
    docker exec two-b rm /root/cut; docker kill two-b; sleep 15; docker start two-b; done; }

down() {
  local one; for one in net watch; do [ ! -s $state/$one.pid ] || kill "$(cat $state/$one.pid)"; done 2>/dev/null
  docker rm -fv two-a two-b two-registry >/dev/null 2>&1; docker network rm $network >/dev/null 2>&1; rm -rf $state; }

second() { # what second-server.sh gets
  docker exec -e PODNEST_THROWAWAY=yes -e B=$b -e KEY=/root/.ssh/to-b -e WIPE=two-b -e ROWS="${ROWS:-1500000}" -e AWAY="${AWAY:-300}" \
    -e CUT_AT="${CUT_AT:-50}" two-a /root/second-server.sh "$@"; }
run() {
  docker cp -q "$here/../second-server.sh" two-a:/root/second-server.sh
  second "$@" || exit
  while A systemctl -q is-active podnest-second; do sleep 3; done
  second report; }

case ${1:-} in
up)
  [ "${PODNEST_THROWAWAY:-}" = yes ] || fail "Set PODNEST_THROWAWAY=yes on a machine you can throw away."
  image=${2:?Which Podnest image?}; docker image inspect "$image" >/dev/null || exit
  down; mkdir -p $state/server $state/podnest
  echo "nameserver $gate" >$state/resolv.conf
  docker network create --subnet 5.6.7.0/24 --gateway $gate $network >/dev/null || exit
  python3 "$here/net.py" $gate >$state/net.log 2>&1 & echo $! >$state/net.pid
  : >$state/server/own.crt; [ -z "${PLAYED_CA:-}" ] || cp "$PLAYED_CA" $state/server/own.crt
  docker run --rm --entrypoint cat "$image" /etc/ssl/certs/ca-certificates.crt | cat - $state/server/own.crt >$state/podnest/all.crt
  cp $state/podnest/all.crt $state/server/
  cat >$state/server/Dockerfile <<'T'
FROM ubuntu:24.04
COPY own.crt /usr/local/share/ca-certificates/own.crt
COPY all.crt /tmp/all.crt
# The servers reach only port 443 of others. net.py passes that on.
RUN sed -i 's|http://|https://|' /etc/apt/sources.list.d/* && get="-o Acquire::https::CAInfo=/tmp/all.crt" && \
  apt-get $get update -q && DEBIAN_FRONTEND=noninteractive apt-get $get install -yq --no-install-recommends \
    systemd systemd-sysv dbus ca-certificates curl iproute2 iptables iputils-ping kmod openssh-server procps && \
  rm /tmp/all.crt && \
  rm -f /etc/ssh/ssh_host_* && rm -f /var/lib/dbus/machine-id && : >/etc/machine-id && systemctl enable ssh && mkdir -p /etc/docker && \
  echo '{"insecure-registries":["5.6.7.1:5000"]}' >/etc/docker/daemon.json
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
T
  # The program passes the certificates on to what builds apps, see buildkit.rs.
  printf 'FROM %s\nCOPY all.crt /etc/ssl/certs/ca-certificates.crt\nENV SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt\n' "$image" >$state/podnest/Dockerfile
  docker build -q --add-host archive.ubuntu.com:$gate --add-host security.ubuntu.com:$gate -t two-server $state/server >/dev/null || exit
  docker build -q -t 127.0.0.1:5000/podnest:latest $state/podnest >/dev/null || exit
  docker run -d --name two-registry -p $gate:5000:5000 -p 127.0.0.1:5000:5000 registry:2 >/dev/null || exit
  sleep 2; docker push -q 127.0.0.1:5000/podnest:latest >/dev/null || exit
  server two-a $a; server two-b $b
  # Each played server has its own SSH key, so it cannot be in the image.
  B sh -c 'ssh-keygen -qA; systemctl reset-failed ssh.service ssh.socket; systemctl restart ssh.socket'
  "$0" watch >/dev/null 2>&1 & echo $! >$state/watch.pid
  echo "Both servers are up. A gets Podnest now."
  docker cp -q "$here/../real-server.sh" two-a:/root/real-server.sh; docker cp -q "$here/../../install.sh" two-a:/usr/local/src/
  # real-server.sh refuses a server with another disk, and Docker in a container needs one. So A hides it at the start.
  A sh -c 'printf "#!/bin/sh\n" >/usr/local/bin/findmnt; chmod +x /usr/local/bin/findmnt'
  docker exec -e PODNEST_THROWAWAY=yes -e WIPE=two-a -e KEEP=1 -e TLS=internal -e ROWS=1000 \
    -e INSTALL="bash /usr/local/src/install.sh --image $gate:5000/podnest --tls internal --yes" two-a bash /root/real-server.sh start || exit
  A rm /usr/local/bin/findmnt
  # Up to its first restart. That is all second-server.sh needs, and the rest is tried by real-server.sh itself.
  until A test -e /root/podnest-trial/restart; do A systemctl -q is-active podnest-trial || break; sleep 2; done
  A sh -c 'systemctl disable -q --now podnest-trial; echo end >/root/podnest-trial/phase; cat /root/podnest-trial/report.txt'
  A sh -c 'mkdir -p -m 700 /root/.ssh; ssh-keygen -q -t ed25519 -N "" -f /root/.ssh/to-b'
  A cat /root/.ssh/to-b.pub | docker exec -i two-b sh -c 'umask 077; mkdir -p /root/.ssh; cat >/root/.ssh/authorized_keys'
  A test -s /root/podnest-trial/api-key || fail "Podnest on A is not ready. See above, and /root/podnest-trial in two-a."
  echo "Ready for: $0 start"
  ;;
start | remove) run "$@" ;;
report) second report ;;
watch) watch ;;
down) down ;;
*) sed -n '2,16s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
