#!/bin/sh
# Installs Podnest on Ubuntu 22.04, 24.04 or 26.04, or Debian 12 or 13:
#
#   curl -fsSL https://podnest.dev/install.sh | sh
#
# With your own domains, instead of a free address:
#
#   curl -fsSL https://podnest.dev/install.sh | sh -s -- --domain deploy.example.com --apps-domain apps.example.com
#
# To see all options: curl -fsSL https://podnest.dev/install.sh | sh -s -- --help
#
# It is safe to run again: it continues where it stopped, and never replaces an installed version.
# This file only prepares the server. The scripts that belong to a version are inside its image.

# "sh" is a smaller shell than bash on these systems, so everything below goes to bash.
as_root=
if [ "$(id -u)" != 0 ] && command -v sudo >/dev/null 2>&1; then as_root=sudo; fi
exec $as_root bash -s -- "$@" <<'END_OF_INSTALLER'
set -euo pipefail

app=/opt/podnest
data=/var/lib/podnest
swapfile=/swapfile.podnest
key=$data/data/secret.key

usage() {
  cat <<'T'
Usage: install.sh [options]

  --domain NAME        Address of the dashboard, such as deploy.example.com
  --apps-domain NAME   Apps get addresses under it, such as apps.example.com
                       Without these two, Podnest starts on a free address from sslip.io
  --database KIND      sqlite (the default) or postgres, for Podnest's own data
  --version X          Install this version instead of the newest one
  --server-ip IP       Public address of this server, if it cannot be found
  --bind IP            Use only this IPv4 address of the server, so that another web server can use the others
  --tls internal       Certificates that browsers do not trust. For tests only
  --no-dashboard       Only the API, for the podnest program and scripts
  --image NAME         Use another image
  --restore FILE       Fill the new Podnest from the backups of a lost server. FILE is its recovery file
  --yes                Do not wait for DNS records
T
}

say() { printf '%s\n' "$*"; }
step() { printf '\n%s\n' "$*"; }
fail() { printf '\nError: %s\n' "$*" >&2; exit 1; }

# The script itself arrives on standard input, so questions go straight to the terminal.
question() { # prompt. The answer lands in $answer
  answer=
  [ "$yes" = 0 ] || return 1
  { exec 3<>/dev/tty; } 2>/dev/null || return 1
  printf '%s' "$1" >&3
  read -r answer <&3 || true
  exec 3>&-
}

# --- Checks, before anything is changed ------------------------------------------------------

check_system() {
  local id version
  id=$(. /etc/os-release && echo "${ID:-}") version=$(. /etc/os-release && echo "${VERSION_ID:-}")
  case "$id $version" in
    "ubuntu 22.04" | "ubuntu 24.04" | "ubuntu 26.04" | "debian 12" | "debian 13") ;;
    *) fail "This is ${id:-an unknown system} $version. Podnest supports Ubuntu 22.04, 24.04 and 26.04, and Debian 12 and 13." ;;
  esac
  case $(uname -m) in
    x86_64 | aarch64) ;;
    *) fail "This processor ($(uname -m)) is not supported. Podnest needs x86-64 or ARM64." ;;
  esac
  memory_mb=$(awk '/^MemTotal:/ { print int($2 / 1024) }' /proc/meminfo)
  [ "$memory_mb" -ge 900 ] || say "Warning: this server has only $memory_mb MB of memory. Podnest needs 1 GB."
  [ "$(df -Pk /var | awk 'NR == 2 { print int($4 / 1048576) }')" -ge 5 ] || fail "Podnest needs at least 5 GB of free disk space."
}

valid_ip() { # IPv4
  local part parts
  [[ $1 =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ && $1 != 0.0.0.0 ]] || return 1
  IFS=. read -ra parts <<<"$1"
  for part in "${parts[@]}"; do [ "$((10#$part))" -le 255 ] || return 1; done
}

check_ports() {
  local port at='.*'
  ! docker inspect podnest-caddy >/dev/null 2>&1 || return 0 # they are ours
  # Without IPv6 there is no tcp6 file, so "cat" may fail. Only the answer of awk counts.
  set +o pipefail
  if [ -n "$bind" ]; then
    # Only who listens there or everywhere is in the way. The kernel writes the four parts from back to front.
    at=$(printf '%02X' $(awk -F. '{ print $4, $3, $2, $1 }' <<<"$bind"))
    at="(0000000000000000FFFF0000)?$at|(00000000)+"
  fi
  for port in 80 443; do
    # State 0A is "listening". This works without any extra program.
    if cat /proc/net/tcp /proc/net/tcp6 2>/dev/null | awk -v p="^($at):$(printf %04X $port)$" '$4 == "0A" && $2 ~ p { found = 1 } END { exit !found }'; then
      fail "Port $port is already used by another program, such as nginx, Apache or another platform. Stop it, then run this again."
    fi
  done
  set -o pipefail
}

valid_domain() { [[ ${#1} -le 200 && $1 =~ ^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]([a-z0-9-]{0,61}[a-z0-9])?$ ]]; }

# Sets the variable named $1. Keeps asking until the answer is a domain.
ask_domain() { # variable, option, prompt
  local value=${!1}
  while true; do
    value=${value,,} value=${value#http*://} value=${value%/} value=${value#\*.}
    if [ -n "$value" ]; then
      valid_domain "$value" && break
      say "\"$value\" is not a domain name. It should look like deploy.example.com"
    fi
    question "$3" || fail "Give a valid $2. There is no terminal to ask on, or --yes was used."
    value=$answer
  done
  printf -v "$1" '%s' "$value"
}

# sslip.io answers every name that holds an IP address with that address, so nobody has to add DNS records.
free_addresses() {
  find_ip
  [[ $server_ip =~ ^[0-9]+(\.[0-9]+){3}$ ]] || fail "The public address of this server could not be found. Add --server-ip with it, or --domain and --apps-domain."
  domain=podnest.${server_ip//./-}.sslip.io apps_domain=apps.${server_ip//./-}.sslip.io
}

ask_domains() {
  ask_domain domain --domain "Dashboard domain:  "
  ask_domain apps_domain --apps-domain "Apps domain:       "
  # An app next to the dashboard could otherwise take its address, or read its sign-in cookies.
  [ "$domain" != "$apps_domain" ] || fail "The dashboard and the apps need different domains, such as deploy.example.com and apps.example.com."
  [[ $domain != *".$apps_domain" ]] || fail "The dashboard cannot be under the apps domain. Use something like deploy.example.com and apps.example.com."
}

# --- The server ------------------------------------------------------------------------------

# Never stops to ask, and never restarts other programs of the server, such as SSH. A changed config file, such as one left by an earlier containerd, is kept.
apt() {
  DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1 \
    apt-get -qq -o DPkg::Lock::Timeout=300 -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold "$@" >/dev/null
}

install_docker() {
  local id codename version missing=()
  command -v curl >/dev/null || missing+=(curl)
  command -v ip >/dev/null || missing+=(iproute2)
  [ -d /etc/ssl/certs ] || missing+=(ca-certificates)
  if [ ${#missing[@]} -gt 0 ]; then
    apt update
    apt install -y --no-install-recommends ca-certificates "${missing[@]}"
  fi

  if ! command -v docker >/dev/null; then
    step "Installing Docker from Docker's own package source..."
    id=$(. /etc/os-release && echo "$ID") codename=$(. /etc/os-release && echo "$VERSION_CODENAME")
    install -m 0755 -d /etc/apt/keyrings
    if ! grep -qrs download.docker.com /etc/apt/sources.list.d; then
      curl -fsSL "https://download.docker.com/linux/$id/gpg" -o /etc/apt/keyrings/docker.asc
      chmod a+r /etc/apt/keyrings/docker.asc
      echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/$id $codename stable" >/etc/apt/sources.list.d/docker.list
      chmod a+r /etc/apt/sources.list.d/docker.list
    fi
    apt update
    apt install -y docker-ce docker-ce-cli containerd.io docker-compose-plugin
  fi
  case $(readlink -f "$(command -v docker)") in
    */snap*) fail "Docker was installed with snap, which cannot use the folders Podnest needs. Remove it with \"snap remove docker\", then run this again." ;;
  esac
  if [ -d /run/systemd/system ]; then systemctl -q enable --now docker || true; fi
  docker info >/dev/null 2>&1 || fail "Docker is installed but not running. See: journalctl -u docker"
  version=$(docker version -f '{{.Server.Version}}')
  [ "${version%%.*}" -ge 28 ] || fail "Docker $version is too old. Podnest needs 28 or newer."
  docker compose version >/dev/null 2>&1 || fail "Docker has no Compose plugin. Install docker-compose-plugin, or docker-compose-v2 on Ubuntu's own Docker, then run this again."
}

# Without swap, one large build can bring down a small server.
add_swap() {
  [ "$memory_mb" -lt 3900 ] && [ "$(wc -l </proc/swaps)" -le 1 ] && [ ! -e $swapfile ] || return 0
  step "Adding 2 GB of swap, because this server has less than 4 GB of memory..."
  if (umask 077 && dd if=/dev/zero of=$swapfile bs=1M count=2048 status=none) &&
    mkswap $swapfile >/dev/null && swapon $swapfile; then
    echo "$swapfile none swap sw 0 0" >>/etc/fstab
  else
    rm -f $swapfile
    say "Warning: this server does not allow swap. Large builds may run out of memory."
  fi
}

# --- DNS -------------------------------------------------------------------------------------

private_ip() { [[ $1 =~ ^(10\.|127\.|169\.254\.|192\.168\.|172\.(1[6-9]|2[0-9]|3[01])\.|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.) ]]; }

find_ip() {
  [ -z "$server_ip" ] || return 0
  if [ -n "$bind" ] && ! private_ip "$bind"; then server_ip=$bind; return; fi
  server_ip=$(ip -4 route get 1.1.1.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p' | head -n 1) || true
  # Many clouds give the server only a private address. Then a web page has to tell us.
  if [ -z "$server_ip" ] || private_ip "$server_ip"; then
    server_ip=$(curl -fsS -4 -m 10 ${bind:+--interface "$bind"} https://one.one.one.one/cdn-cgi/trace 2>/dev/null | sed -n 's/^ip=//p') || true
  fi
  [ -n "$server_ip" ] || server_ip="(this server's public address)"
}

points_here() { getent ahostsv4 "$1" 2>/dev/null | awk '{ print $1 }' | grep -xF "$server_ip" >/dev/null; }

check_dns() {
  local name wrong
  step "Add these DNS records:"
  say "  A   $(printf %-32s "$domain") $server_ip"
  say "  A   $(printf %-32s "*.$apps_domain") $server_ip"
  dns_ready=0
  while true; do
    question $'\nPress Enter when they are added, or type "skip" to do it later: ' || break
    [ "$answer" != skip ] || break
    wrong=
    for name in "$domain" "podnest-check.$apps_domain"; do points_here "$name" || wrong+=" $name"; done
    [ -n "$wrong" ] || break
    say "Not pointing to $server_ip yet:$wrong"
    say "New records can take a few minutes. If they go through a proxy such as Cloudflare's, type \"skip\"."
  done
  if points_here "$domain"; then dns_ready=1; fi
}

# --- Podnest ---------------------------------------------------------------------------------

old_setting() { # reads an answer from an unfinished or removed install
  local file
  for file in "$app/.env" "$data/settings.env"; do
    if [ -s "$file" ]; then sed -n "s/^$1=//p" "$file" | tail -n 1; return; fi
  done
}

read_old_answers() {
  : "${domain:=$(old_setting PODNEST_DASHBOARD_DOMAIN)}" "${apps_domain:=$(old_setting PODNEST_APPS_DOMAIN)}"
  : "${image:=$(old_setting PODNEST_IMAGE)}" "${tls:=$(old_setting PODNEST_TLS)}"
  : "${dashboard:=$(old_setting PODNEST_DASHBOARD)}"
  : "${dashboard:=on}"
  local kept
  kept=$(old_setting PODNEST_DATABASE)
  [ -z "$kept" ] || [ -z "$database" ] || [ "$kept" = "$database" ] || fail "The data in $data uses $kept, so --database $database would not find it."
  database=${kept:-${database:-sqlite}}
  password=$(old_setting PODNEST_POSTGRES_PASSWORD)
  : "${bind:=$(old_setting PODNEST_BIND)}"
  : "${image:=ghcr.io/sandipansingh/podnest}" "${tls:=public}"
  : "${password:=$(random_hex)}"
  case $database in sqlite | postgres) ;; *) fail "--database must be sqlite or postgres." ;; esac
  case $dashboard in on | off) ;; *) fail "PODNEST_DASHBOARD in the kept settings must be on or off." ;; esac
  case $tls in public | internal) ;; *) fail "--tls must be public or internal." ;; esac
}
random_hex() { od -An -N32 -tx1 /dev/urandom | tr -d ' \n'; }

download() {
  local container
  step "Downloading Podnest..."
  docker pull -q "$image:$version" >/dev/null || fail "Could not download $image:$version."
  found=$(docker image inspect -f '{{index .Config.Labels "org.opencontainers.image.version"}}' "$image:$version")
  [[ $found =~ ^[0-9]+\.[0-9]+\.[0-9]+[0-9A-Za-z.-]*$ ]] || fail "The image $image:$version does not say which version it is."
  # Keep the exact version, so a restart never brings a different one.
  [ "$found" = "$version" ] || docker tag "$image:$version" "$image:$found"
  mkdir -p $app
  rm -rf $app/files
  container=$(docker create "$image:$found")
  docker cp -q "$container:/usr/share/podnest" $app/files
  docker rm "$container" >/dev/null
  cp $app/files/compose.yml $app/compose.yml
  install -m 755 $app/files/podnest-admin $app/podnest-admin
}

write_settings() {
  local url=sqlite://$data/data/podnest.db caddy postgres
  [ "$database" = sqlite ] || url=postgres://podnest:$password@podnest-postgres:5432/podnest
  caddy=$(sed -n 's/^CADDY_IMAGE=//p' $app/files/versions.env)
  # PostgreSQL cannot read files of another main version, so kept data keeps its version.
  postgres=$(old_setting PODNEST_POSTGRES_IMAGE)
  : "${postgres:=$(sed -n 's/^POSTGRES_IMAGE=//p' $app/files/versions.env)}"
  (
    umask 077
    cat >$app/.env.new <<T
PODNEST_IMAGE=$image
PODNEST_VERSION=$found
PODNEST_DASHBOARD_DOMAIN=$domain
PODNEST_APPS_DOMAIN=$apps_domain
PODNEST_TLS=$tls
PODNEST_DASHBOARD=$dashboard
PODNEST_DATABASE=$database
PODNEST_DATABASE_URL=$url
PODNEST_POSTGRES_PASSWORD=$password
PODNEST_CADDY_IMAGE=$caddy
PODNEST_POSTGRES_IMAGE=$postgres
T
    [ -z "$bind" ] || echo "PODNEST_BIND=$bind" >>$app/.env.new
    mkdir -p $data/data
    chmod 700 $data $data/data
    # A new install gets a link that works once, so no stranger can claim it first.
    if [ ! -e $data/data/podnest.db ] && [ ! -e $data/postgres ] && [ ! -e $data/data/setup-token ]; then
      random_hex >$data/data/setup-token
    fi
  )
  mv $app/.env.new $app/.env
}

finish() {
  local site=https://$domain ok=0 until
  touch $app/installed
  if [ "$tls" = public ] && [ "$dns_ready" = 1 ]; then
    step "Getting a certificate..."
    until=$((SECONDS + ${PODNEST_CERTIFICATE_SECONDS:-60}))
    while [ $SECONDS -lt $until ]; do
      # Asked on this server, because many servers cannot reach their own public address.
      if curl -fsS -m 5 -o /dev/null --noproxy '*' --resolve "$domain:443:${bind:-127.0.0.1}" "$site/api/v1/system/health" 2>/dev/null; then ok=1; break; fi
      sleep 2
    done
    if [ $ok = 0 ] && [[ $domain == *.sslip.io ]]; then
      # Better a warning in the browser than a page that does not open at all.
      sed -i 's/^PODNEST_TLS=.*/PODNEST_TLS=internal/' $app/.env
      $app/podnest-admin start || fail "Podnest did not start again. See: docker logs podnest-web"
      tls=internal
      say "No certificate came yet, so your browser will show a warning. You can go on past it."
      say "Usually ports 80 and 443 are closed in your provider's firewall. Open them, then run:"
      say "  podnest-admin change-domain --tls public"
    fi
  fi
  if [ -s $data/data/setup-token ] && [ "$dashboard" = off ]; then
    step "Ready, without the dashboard: $site/api/v1"
    say "Nobody has an account yet. This code makes the first one, once: $(cat $data/data/setup-token)"
    say "How to use it: https://podnest.dev/docs/operate/without-dashboard/"
  elif [ -s $data/data/setup-token ]; then
    step "Ready: $site/setup?token=$(cat $data/data/setup-token)"
    say "This link works once. Open it to create your account."
  else
    step "Ready: $site"
  fi
  if [ "$tls" = public ] && [ $ok = 0 ]; then
    say "The address does not answer over HTTPS yet. It will, once DNS points here and ports 80 and 443 are open."
    say "Many providers have a firewall of their own, where you open these two ports."
  fi
  if [[ $domain == *.sslip.io ]]; then
    say
    say "This free address from sslip.io is for trying Podnest out. If $server_ip is not this server, install with --server-ip."
    say "Use your own domain before you put anything important here: podnest-admin change-domain"
  fi
  if [[ $found == *-preview* ]]; then
    say
    say "Version $found is an early preview, not the beta. Don't use it for anything important yet."
  fi
  say
  say "Save a copy of $key somewhere safe."
  say "Without it, nobody can read the secrets in a backup, not even you."
  say "Later: podnest-admin status, update, back or uninstall"
}

main() {
  domain='' apps_domain='' database='' version=latest server_ip='' bind='' tls='' image='' restore='' dashboard='' yes=0
  while [ $# -gt 0 ]; do
    case $1 in
      --yes) yes=1 ;;
      --no-dashboard) dashboard=off ;;
      -h | --help) usage; exit 0 ;;
      --domain | --apps-domain | --database | --version | --server-ip | --bind | --tls | --image | --restore)
        [ $# -ge 2 ] || fail "$1 needs a value."
        case $1 in
          --domain) domain=$2 ;;
          --apps-domain) apps_domain=$2 ;;
          --database) database=$2 ;;
          --version) version=$2 ;;
          --server-ip) server_ip=$2 ;;
          --bind) bind=$2 ;;
          --tls) tls=$2 ;;
          --image) image=$2 ;;
          --restore) restore=$2 ;;
        esac
        shift
        ;;
      *) usage >&2; fail "Unknown option: $1" ;;
    esac
    shift
  done
  [ "$(id -u)" = 0 ] || fail "Run this as root."
  if [ -e $app/installed ]; then
    say "Podnest is already installed. To update it, run: podnest-admin update"
    say "To give it other domains, run: podnest-admin change-domain"
    exit 0
  fi

  if [ -s $data/updates/in-progress ]; then
    say "An update was cut off, and Podnest was removed before it was repaired."
    say "The database in $data/data may be half changed. Copies from before each update are in $data/updates."
    fail "Put the database you want in $data/data, remove $data/updates/in-progress, then run this again."
  fi

  [ -z "$restore" ] || { [ -s "$restore" ] && [ -r "$restore" ]; } || fail "The recovery file $restore is missing or empty."
  check_system
  read_old_answers
  [ -z "$bind" ] || valid_ip "$bind" || fail "--bind must be one IPv4 address of this server, not \"$bind\"."
  check_ports
  [ -z "$restore" ] || [ "$database" = sqlite ] || fail "--restore works only with SQLite. Move to PostgreSQL afterwards with: podnest-admin use-postgres"
  [ -z "$domain$apps_domain" ] || ask_domains
  add_swap
  install_docker
  [ -z "$bind" ] || [[ $(ip -4 route get "$bind" 2>/dev/null) == local\ * ]] || fail "This server does not have the address $bind. See: ip -4 address"
  if [ -z "$domain" ]; then free_addresses; fi
  find_ip
  if [[ $domain == *.sslip.io ]]; then dns_ready=1; else check_dns; fi
  download
  write_settings
  step "Starting Podnest..."
  if ! $app/podnest-admin start; then
    docker logs --tail 15 podnest-web 2>&1 | sed 's/^/  /' || true
    fail "Podnest did not start. Its last lines are above. You can run this again after fixing the cause."
  fi
  if [ -n "$restore" ]; then
    step "Restoring from the backups..."
    if ! $app/podnest-admin restore-server "$restore" --yes; then
      touch $app/installed
      fail "Podnest is installed, but still empty. After fixing the cause, run: podnest-admin restore-server $restore"
    fi
  fi
  finish
}

# On the last line and in brackets, so that a download that stops half way runs nothing.
{ main "$@"; exit; }
END_OF_INSTALLER
