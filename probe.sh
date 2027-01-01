set -x
if [ "$1" != own ]; then
  mkdir -p /root/.docker/cli-plugins
  curl -fsSL "https://github.com/docker/compose/releases/download/$1/docker-compose-linux-x86_64" -o /root/.docker/cli-plugins/docker-compose
  chmod +x /root/.docker/cli-plugins/docker-compose
fi
docker version -f '{{.Server.Version}}'; docker compose version
cat /etc/docker/daemon.json
ip -6 addr; ip -6 route; ls /etc/netplan
show() { for f in all eth0; do for k in forwarding accept_ra disable_ipv6; do echo "$f $k $(cat /proc/sys/net/ipv6/conf/$f/$k)"; done; done; ip6tables -S FORWARD | head -3; }
show
# a server that has only IPv6
ip netns add far; ip link add v0 type veth peer name v1 netns far
ip addr add 2001:db8:1::1/64 dev v0 nodad; ip link set v0 up
ip -n far addr add 2001:db8:1::2/64 dev v1 nodad; ip -n far link set v1 up; ip -n far link set lo up
ip netns exec far python3 -m http.server --bind 2001:db8:1::2 8022 >/dev/null 2>&1 &
sleep 1; curl -sm 3 -o /dev/null -w '%{http_code}\n' 'http://[2001:db8:1::2]:8022/'
c() { docker compose -f v6.yml "$@"; echo "exit $?"; }
see() { docker ps -a --format '{{.ID}} {{.Names}} {{.Status}}'; docker network inspect v6try_engine -f '{{.Id}} {{.EnableIPv6}} {{json .IPAM.Config}}'; docker exec v6try-engine-1 wget -T 3 -qO /dev/null 'http://[2001:db8:1::2]:8022/'; echo "reach: $?"; docker exec v6try-engine-1 ip -6 route; }
c up -d --no-deps web engine; see
echo "=== ON"; export PODNEST_IPV6=true; c up -d --no-deps web engine; see; show
echo "=== again"; c up -d --no-deps web engine; see
echo "=== OFF"; export PODNEST_IPV6=false; c up -d --no-deps web engine; see; show
echo "=== by hand ON"; export PODNEST_IPV6=true; c rm -sf engine; docker network rm v6try_engine; c up -d --no-deps web engine; see
c down -t 0
echo "=== switched off in Linux"; sysctl -w net.ipv6.conf.all.disable_ipv6=1 net.ipv6.conf.default.disable_ipv6=1
c up -d --no-deps web engine; see
c down -t 0
true
