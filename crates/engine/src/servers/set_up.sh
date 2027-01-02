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
    "ubuntu 22.04" | "ubuntu 24.04" | "ubuntu 26.04" | "debian 12" | "debian 13") ;;
    *) fail "Docker is missing on this server, and Podnest can install it only on Ubuntu 22.04, 24.04 and 26.04, and Debian 12 and 13. Install Docker 28 or newer yourself, then check the server again." ;;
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

need_image() {
  docker image inspect "$IMAGE" >/dev/null 2>&1 || docker pull -q "$IMAGE" >/dev/null || fail "This server could not download $IMAGE. Does it have access to the internet?"
}

# The same as the Caddy that the installer starts on the main server. PORTS is a list of options.
make_caddy() { # name
  # When the config is replaced, waiting connections move to the new one instead of being reset. Linux
  # before 5.14 does not know this.
  migrate=; [ ! -e /proc/sys/net/ipv4/tcp_migrate_req ] || migrate="--sysctl net.ipv4.tcp_migrate_req=1"
  # shellcheck disable=SC2086
  docker create --name "$1" --label dev.podnest.part=caddy --restart unless-stopped \
    --stop-timeout 35 --network "name=$NETWORK,gw-priority=100" $PORTS $migrate \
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
}

caddy_runs() {
  tries=0
  until docker exec "$CADDY" test -S /run/caddy/admin.sock 2>/dev/null; do
    tries=$((tries + 1))
    [ "$tries" -le 30 ] && [ "$(docker inspect -f '{{.RestartCount}}' "$CADDY")" -lt 3 ] || return 1
    sleep 1
  done
}

stopped_on_purpose() { # Whoever took its restart rule away wants it to stay stopped, see front_watch in engine.
  [ "$(docker inspect -f '{{.State.Running}} {{.HostConfig.RestartPolicy.Name}}' "$CADDY")" = "false no" ]
}

SAVED=$DATA/config/caddy/autosave.json
# Visitors wait for a few seconds. The old one is kept until the new one answers.
replace_caddy() {
  docker rm -f "$CADDY-new" >/dev/null 2>&1 || true
  make_caddy "$CADDY-new" || fail "The new Caddy could not be made on this server. The old one still runs."
  for network in $(docker inspect -f '{{range $name, $_ := .NetworkSettings.Networks}}{{$name}} {{end}}' "$CADDY"); do
    [ "$network" != "$NETWORK" ] || continue
    # The network may have gone meanwhile.
    docker network connect --gw-priority -1 "$network" "$CADDY-new" >/dev/null 2>&1 ||
      ! docker network inspect "$network" >/dev/null 2>&1 || {
      docker rm -f "$CADDY-new" >/dev/null
      fail "The new Caddy could not join the network $network. The old one still runs."
    }
  done
  # From here on, a lost connection must not stop us half way.
  trap '' HUP INT TERM PIPE
  # The new one puts it aside if it cannot read it, and the old one needs it to have its sites again.
  [ ! -e "$SAVED" ] || cp -p "$SAVED" "$SAVED.before" || fail "The disk of this server is full, so Caddy was not replaced."
  docker stop "$CADDY" >/dev/null || fail "Caddy could not be stopped on this server, so it was not replaced."
  docker rename "$CADDY" "$CADDY-old" && docker rename "$CADDY-new" "$CADDY" || true
  rm -f "$RUN/admin.sock" # or the old one's would pass for the new one's
  if docker start "$CADDY" >/dev/null 2>&1 && caddy_runs; then
    docker rm -f "$CADDY-old" >/dev/null
    rm -f "$DATA/refused-image" "$SAVED.before"
  else
    # So that the sites do not pause again for it every hour.
    echo "$IMAGE" >"$DATA/refused-image"
    put_old_back
    docker start "$CADDY" >/dev/null 2>&1 && caddy_runs || fail "Caddy does not run on this server. See: docker logs $CADDY"
    fail "The new Caddy, $IMAGE, did not start on this server. The old one is back."
  fi
  trap - HUP INT TERM PIPE
}
put_old_back() {
  docker inspect "$CADDY-old" >/dev/null 2>&1 || return 0
  docker rm -f "$CADDY" >/dev/null 2>&1 || true
  [ ! -e "$SAVED.before" ] || mv "$SAVED.before" "$SAVED"
  docker rename "$CADDY-old" "$CADDY"
}

# The server may have stopped while Caddy was replaced. If the new one already answers, it stays.
if docker inspect "$CADDY-old" >/dev/null 2>&1 && docker exec "$CADDY" test -S /run/caddy/admin.sock 2>/dev/null; then
  docker rm -f "$CADDY-old" >/dev/null
  rm -f "$SAVED.before"
fi
put_old_back
docker rm -f "$CADDY-new" >/dev/null 2>&1 || true

if ! docker inspect "$CADDY" >/dev/null 2>&1; then
  for port in $CHECK_PORTS; do
    ! port_in_use "$port" || fail "Port $port on this server is already used by another program, such as nginx or Apache. Stop it, then check the server again."
  done
  need_image
  docker network inspect "$NETWORK" >/dev/null 2>&1 || docker network create --label dev.podnest.part=caddy "$NETWORK" >/dev/null
  mkdir -p "$RUN" "$GATE" "$DATA/data" "$DATA/config"
  chmod 700 "$RUN" "$DATA"
  make_caddy "$CADDY"
fi
! stopped_on_purpose || exit 0
if [ -n "$REPLACE" ] && [ "$(docker inspect -f '{{.Config.Image}}' "$CADDY")" != "$IMAGE" ] &&
  [ "$(cat "$DATA/refused-image" 2>/dev/null)" != "$IMAGE" ]; then
  need_image
  replace_caddy
  exit 0
fi
said=$(docker start "$CADDY" 2>&1 >/dev/null) || {
  docker rm -f "$CADDY" >/dev/null 2>&1 || true
  fail "The part that receives visitors could not start on this server: $(echo "$said" | head -1)"
}
caddy_runs || fail "The part that receives visitors does not run on this server. See: docker logs $CADDY"
