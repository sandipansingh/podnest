if [ "$1" != own ]; then
  mkdir -p /root/.docker/cli-plugins
  curl -fsSL "https://github.com/docker/compose/releases/download/$1/docker-compose-linux-x86_64" -o /root/.docker/cli-plugins/docker-compose
  chmod +x /root/.docker/cli-plugins/docker-compose
fi
docker version -f '{{.Server.Version}}'; docker compose version
ip -6 addr; ip -6 route; cat /proc/sys/net/ipv6/conf/all/forwarding
taken=$(ss -Hltnp '( sport = :80 or sport = :443 )'); [ -z "$taken" ] || { echo "PORT TAKEN: $taken"; exit 9; }
export PODNEST_THROWAWAY=yes
bash install/tests/on-server.sh broken-updates sqlite; result=$?
ip -6 route; exit $result
