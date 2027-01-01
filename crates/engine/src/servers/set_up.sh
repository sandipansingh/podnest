# Makes a server ready for apps. Runs there as root, over SSH, and may run again at any time.
# The settings above this line come from set_up.rs.
set -eu

# Exit code 64 means that the last line is written for the person who added the server.
fail() {
  echo "$*" >&2
  exit 64
}

port_in_use() { # port
  # State 0A is "listening". This works without any extra program.
  cat /proc/net/tcp /proc/net/tcp6 2>/dev/null |
    awk -v p=":$(printf %04X "$1")\$" '$4 == "0A" && $2 ~ p { found = 1 } END { exit !found }'
}

install_docker() {
  id=$(. /etc/os-release && echo "${ID:-}")
  version=$(. /etc/os-release && echo "${VERSION_ID:-}")
  codename=$(. /etc/os-release && echo "${VERSION_CODENAME:-}")
  case "$id $version" in
    "ubuntu 22.04" | "ubuntu 24.04" | "debian 12") ;;
    *) fail "Docker is missing on this server, and Podnest can install it only on Ubuntu 22.04, Ubuntu 24.04 and Debian 12. Install Docker 28 or newer yourself, then check the server again." ;;
  esac
  # Never restarts other programs of the server, such as a database. The installer does the same.
  export DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1
  apt="apt-get -qq -o DPkg::Lock::Timeout=300 -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold"
  $apt update >/dev/null
  $apt install -y --no-install-recommends ca-certificates curl >/dev/null
  install -m 0755 -d /etc/apt/keyrings
  if ! grep -qrs download.docker.com /etc/apt/sources.list.d; then
    curl -fsSL "https://download.docker.com/linux/$id/gpg" -o /etc/apt/keyrings/docker.asc
    chmod a+r /etc/apt/keyrings/docker.asc
    echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/$id $codename stable" >/etc/apt/sources.list.d/docker.list
    $apt update >/dev/null
  fi
  $apt install -y docker-ce docker-ce-cli containerd.io docker-compose-plugin >/dev/null
}

# Keeps apps away from this server's private network and its own programs. "set -e" does not work in
# a function whose result is asked for.
set_firewall() {
  folder=/usr/local/lib/podnest units=/etc/systemd/system
  mkdir -p "$folder" &&
    printf %s "$FIREWALL" >"$folder/podnest-firewall.new" &&
    chmod 755 "$folder/podnest-firewall.new" &&
    mv "$folder/podnest-firewall.new" "$folder/podnest-firewall" || return 1
  if [ -d /run/systemd/system ]; then
    # So that the rules are there after a restart, before any app starts.
    printf %s "$FIREWALL_SERVICE" >"$units/podnest-firewall.service" &&
      printf %s "$FIREWALL_PATH" >"$units/podnest-firewall.path" &&
      printf %s "$FIREWALL_TIMER" >"$units/podnest-firewall.timer" &&
      systemctl daemon-reload &&
      systemctl -q enable podnest-firewall.service &&
      systemctl -q enable --now podnest-firewall.path podnest-firewall.timer || return 1
  fi
  "$folder/podnest-firewall" find-old
}

command -v docker >/dev/null || install_docker
if [ -d /run/systemd/system ]; then systemctl -q enable --now docker || true; fi
case $(readlink -f "$(command -v docker)") in
  */snap*) fail "Docker was installed with snap, which cannot use the folders Podnest needs. Remove it with \"snap remove docker\", then check the server again." ;;
esac
version=$(docker version -f '{{.Server.Version}}' 2>/dev/null) || fail "Docker is installed on this server but not running. See: journalctl -u docker"
[ "${version%%.*}" -ge 28 ] || fail "This server has Docker $version. Podnest needs 28 or newer."
[ -z "$(docker ps -q --filter name='^podnest-engine$')" ] || fail "Podnest itself is installed on this server. Add a server without it."

said=$(set_firewall 2>&1) || fail "The firewall that protects your private network from apps could not start on this server: $(echo "$said" | tail -1)"

if ! docker inspect "$CADDY" >/dev/null 2>&1; then
  for port in $CHECK_PORTS; do
    ! port_in_use "$port" || fail "Port $port on this server is already used by another program, such as nginx or Apache. Stop it, then check the server again."
  done
  docker image inspect "$IMAGE" >/dev/null 2>&1 || docker pull -q "$IMAGE" >/dev/null || fail "This server could not download $IMAGE. Does it have access to the internet?"
  docker network inspect "$NETWORK" >/dev/null 2>&1 || docker network create --label dev.podnest.part=caddy "$NETWORK" >/dev/null
  mkdir -p "$RUN" "$GATE" "$DATA/data" "$DATA/config"
  chmod 700 "$RUN" "$DATA"
  # The same as the Caddy that the installer starts on the main server. PORTS is a list of options.
  # shellcheck disable=SC2086
  docker create --name "$CADDY" --label dev.podnest.part=caddy --restart unless-stopped \
    --stop-timeout 35 --network "name=$NETWORK,gw-priority=100" $PORTS \
    -v "$DATA/data:/data" -v "$DATA/config:/config" -v "$RUN:/run/caddy" \
    -v "$GATE:$GATE_INSIDE:ro" \
    --cap-drop ALL --cap-add NET_BIND_SERVICE \
    --log-driver json-file --log-opt max-size=10m --log-opt max-file=3 \
    -e "START=$START" "$IMAGE" \
    sh -c 'printf %s "$START" >/tmp/start.json
      saved=/config/caddy/autosave.json
      if [ -e $saved ] && ! caddy validate --config $saved >/dev/null 2>&1; then
        echo "The saved config is damaged. It is put aside as $saved.damaged"
        mv $saved $saved.damaged
      fi
      exec caddy run --config /tmp/start.json --resume' >/dev/null
fi
# Whoever took its restart rule away wants it to stay stopped, see front_watch in engine.
[ "$(docker inspect -f '{{.State.Running}} {{.HostConfig.RestartPolicy.Name}}' "$CADDY")" != "false no" ] || exit 0
said=$(docker start "$CADDY" 2>&1 >/dev/null) || {
  docker rm -f "$CADDY" >/dev/null 2>&1 || true
  fail "The part that receives visitors could not start on this server: $(echo "$said" | head -1)"
}
tries=0
until docker exec "$CADDY" test -S /run/caddy/admin.sock 2>/dev/null; do
  tries=$((tries + 1))
  [ "$tries" -le 30 ] || fail "The part that receives visitors does not run on this server. See: docker logs $CADDY"
  sleep 1
done
