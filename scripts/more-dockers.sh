#!/usr/bin/env bash
# Starts four more Dockers on this machine. They play the other servers in the tests that need
# several. Only for a machine that is thrown away afterwards: it runs as root and changes its firewall.
#
#   sudo scripts/more-dockers.sh start    d2, d3, d4, and small, whose disk has 5 GB
#   scripts/more-dockers.sh env           prints the variables for the tests
#   sudo scripts/more-dockers.sh stop     removes them again
#
# Each has its own network, and a cable from it to this machine: 10.98.<number>.2.
set -euo pipefail
base=/tmp/podnest-dockers
images=(busybox:1.37 caddy:2.11.9-alpine)

allow() { # Between them, and out to the internet.
  for way in -s -d; do
    iptables "$1" DOCKER-USER "$way" 10.98.0.0/16 -j ACCEPT
  done
  iptables -t nat "$1" POSTROUTING -s 10.98.0.0/16 ! -d 10.98.0.0/16 -j MASQUERADE
}

one() { # name, number, where its data is
  local name=$1 number=$2 data=$3 net="podnest-$1"
  mkdir -p "$base/$name" "$data"
  # The one of systemd names an address that only this machine's own network has.
  cp -L "$(ls /run/systemd/resolve/resolv.conf 2>/dev/null || echo /etc/resolv.conf)" "$base/$name/dns"
  ip netns add "$net"
  ip link add "podnest$number" type veth peer name eth0 netns "$net"
  ip addr add "10.98.$number.1/24" dev "podnest$number"
  ip link set "podnest$number" up
  ip -n "$net" addr add "10.98.$number.2/24" dev eth0
  ip -n "$net" link set lo up
  ip -n "$net" link set eth0 up
  ip -n "$net" route add default via "10.98.$number.1"
  # Without the containerd of this machine it starts its own, so that nothing of them gets mixed up.
  # Not "ip netns exec", because that hides the cgroups.
  # shellcheck disable=SC2016
  setsid nohup nsenter --net="/run/netns/$net" unshare --mount sh -c '
    [ ! -d /run/containerd ] || mount -t tmpfs tmpfs /run/containerd
    mount --bind "$1" "$(readlink -f /etc/resolv.conf)"
    shift
    exec dockerd --config-file /dev/null "$@"' sh "$base/$name/dns" \
    -H "unix://$base/$name/docker.sock" -p "$base/$name/pid" --data-root "$data" \
    --exec-root "/run/podnest-dockers/$name" --bip "10.21$number.0.1/24" \
    --default-address-pool "base=10.20$number.0.0/16,size=24" \
    >"$base/$name/log" 2>&1 </dev/null &
  for _ in $(seq 60); do
    docker -H "unix://$base/$name/docker.sock" info >/dev/null 2>&1 && ready=1 && break
    sleep 1
  done
  [ "${ready:-}" ] || { echo "$name did not start" >&2; tail -20 "$base/$name/log" >&2; exit 1; }
  unset ready
  docker -H "unix://$base/$name/docker.sock" load -qi "$base/images.tar" >/dev/null
  echo "$name is ready"
}

case "${1:-}" in
  start)
    mkdir -p "$base/small-disk"
    for image in "${images[@]}"; do docker pull -q "$image"; done
    docker save -o "$base/images.tar" "${images[@]}"
    allow -I
    one d2 2 /var/lib/podnest-dockers/d2
    one d3 3 /var/lib/podnest-dockers/d3
    one d4 4 /var/lib/podnest-dockers/d4
    truncate -s 5G "$base/small.img"
    mkfs.ext4 -qF "$base/small.img"
    mount -o loop "$base/small.img" "$base/small-disk"
    one small 5 "$base/small-disk/docker"
    ;;
  env)
    echo "export PODNEST_TEST_SECOND_DOCKER=$base/d2/docker.sock"
    echo "export PODNEST_TEST_MORE_DOCKERS=$base/d3/docker.sock=10.98.3.2,$base/d4/docker.sock=10.98.4.2"
    echo "export PODNEST_TEST_SMALL_DOCKER=$base/small/docker.sock"
    ;;
  stop)
    for name in d2 d3 d4 small; do
      socket="unix://$base/$name/docker.sock"
      docker -H "$socket" ps -aq 2>/dev/null | xargs -r docker -H "$socket" rm -fv >/dev/null || true
      [ ! -e "$base/$name/pid" ] || kill "$(cat "$base/$name/pid")" || true
      for _ in $(seq 30); do [ -e "$base/$name/pid" ] || break; sleep 1; done
      ip netns del "podnest-$name" 2>/dev/null || true
    done
    allow -D || true
    umount "$base/small-disk" || true
    rm -rf "$base" /var/lib/podnest-dockers
    ;;
  *) echo "start, env or stop" >&2; exit 1 ;;
esac
