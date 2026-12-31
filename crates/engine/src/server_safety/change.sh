# Changes how safe a server is. It runs there as a program of its own, so it goes on when the
# connection breaks. DO says what to change; the other settings are above.
#
# Rules against locking the owner out:
# - A new firewall, and SSH without passwords, take themselves back unless the owner confirms them
#   with a new sign-in. The server does that alone (undo.sh), also after a restart.
# - Only confirmed rules are loaded when the server starts.
# - Nothing here restarts the server.
set -eu

LIB=/usr/local/lib/podnest-safety
UNITS=/etc/systemd/system

# Exit code 64 means that the last line is written for the owner.
fail() {
  echo "$*" >&2
  exit 64
}

apt_get() {
  DEBIAN_FRONTEND=noninteractive NEEDRESTART_MODE=l apt-get -qq -o DPkg::Lock::Timeout=300 \
    -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold "$@" 9>&-
}

need_apt() { has apt-get || fail "This works only on Ubuntu and Debian."; }

install_package() { # packages
  need_apt
  apt_get update
  apt_get install -y --no-install-recommends "$@"
}

reload_ssh() {
  systemctl try-reload-or-restart ssh.service 2>/dev/null || systemctl try-reload-or-restart sshd.service
}

undo() { LOCKED=yes sh "$LIB/undo.sh"; }

# undo.sh waits for the lock that this script holds. So while a change waits to be kept, nothing may
# run here that could take long, or the owner could be locked out for longer.
none_waits() {
  [ -f "$STATE/pending" ] || return 0
  case $DO in
    keep | take_back | unban) ;;
    refresh_updates) exit 0 ;; # the report is still worth making
    *) fail "Another change still waits for you to keep it or take it back." ;;
  esac
}

# From here on the change takes itself back.
arm() { # kind
  mkdir -p "$LIB"
  printf '%s\n' "$UNDO_SCRIPT" >"$LIB/undo.sh"
  cat >"$UNITS/podnest-safety-undo.service" <<EOF
[Unit]
Description=Takes back a change to the firewall or SSH that nobody confirmed
ConditionPathExists=$STATE/pending
After=podnest-safety-firewall.service

[Service]
Type=oneshot
ExecStart=/bin/sh $LIB/undo.sh
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF
  systemctl daemon-reload
  # Older ones than 244 refuse "Restart" here, and then nothing would take the change back.
  if [ "$(systemctl show -p LoadState --value podnest-safety-undo.service)" != loaded ]; then
    rm -f "$UNITS/podnest-safety-undo.service"
    systemctl daemon-reload
    fail "The systemd on this server is too old to take a change back by itself, so nothing was changed."
  fi
  systemctl -q enable podnest-safety-undo.service
  systemctl stop podnest-safety-timer.timer 2>/dev/null || true
  now=$(date +%s)
  rm -f "$STATE/taken-back"
  echo "$1 $now $((now + KEEP_WITHIN))" >"$STATE/pending"
  sync "$STATE/pending"
  systemd-run -q --collect --unit=podnest-safety-timer --on-active="$KEEP_WITHIN" \
    --timer-property=AccuracySec=1s systemctl start podnest-safety-undo.service || {
    undo
    fail "This server could not set a timer, so nothing was changed."
  }
}

firewall_rules() { # SSH's ports
  # The first line makes the second one work when there is no table yet. All of it counts at once.
  echo "table $TABLE"
  echo "delete table $TABLE"
  echo "table $TABLE {"
  echo "  chain input {"
  echo "    type filter hook input priority 10; policy accept;"
  echo "    iifname \"lo\" accept"
  # What containers may reach is decided elsewhere (podnest-firewall and Docker), never here.
  for name in 'docker*' 'br-*' 'podnest-*' 'veth*'; do echo "    iifname \"$name\" accept"; done
  echo "    ct state established,related accept"
  # ICMP, IGMP and ICMPv6. By number, because a small server may not know the names.
  echo "    meta l4proto { 1, 2, 58 } accept"
  # How the server gets its own address.
  echo "    udp dport { 68, 546 } accept"
  for port in $1; do echo "    tcp dport $port accept comment \"ssh\""; done
  echo "    tcp dport { 80, 443 } accept"
  echo "    udp dport 443 accept"
  printf '%s\n' "$NAMED" | while read -r protocol port; do
    [ -z "$port" ] || echo "    $protocol dport $port accept comment \"named\""
  done
  echo "    $READ_SWARM"
  echo "    drop"
  echo "  }"
  echo "}"
}

firewall_on() {
  other=$(other_firewall | head -1)
  [ -z "$other" ] || fail "The firewall $other already runs on this server. Two would get in each other's way, so change $other instead, or switch it off first."
  # Without it, a server with SSH looks like one without.
  has ss || fail "Podnest could not find out which ports are open, because the program ss is missing. Install iproute2 first."
  has nft || install_package nftables
  ports=$(ssh_ports)
  [ -n "$ports$SSH_PORT" ] || [ "$HERE" = yes ] ||
    fail "Podnest could not find out which port SSH uses, so it did not switch the firewall on."
  firewall_rules "$(printf '%s\n' $ports $SSH_PORT | sort -nu)" >"$STATE/firewall.new"
  nft -c -f "$STATE/firewall.new" || fail "This server does not support these firewall rules."
  arm firewall
  nft -f "$STATE/firewall.new" || {
    undo
    fail "The firewall could not be switched on, so nothing was changed."
  }
}

firewall_off() {
  systemctl -q disable podnest-safety-firewall.service 2>/dev/null || true
  rm -f "$SETTINGS/firewall.nft" "$UNITS/podnest-safety-firewall.service"
  systemctl daemon-reload
  ! nft list table $TABLE >/dev/null 2>&1 || nft delete table $TABLE
}

passwords_off() {
  has sshd || fail "This server has no OpenSSH server."
  passwords_allowed || fail "SSH on this server already refuses passwords."
  [ -n "$(working_keys "-90 days")" ] || fail "No administrator has signed in to this server with an SSH key yet, so without passwords you could be locked out. Podnest's own key does not count. Sign in once with your key, then try again."
  arm passwords
  mkdir -p "${SSH_FILE%/*}"
  cat >"$SSH_FILE" <<EOF
# Written by Podnest. Switch passwords on again in the dashboard, or delete this file and reload SSH.
PasswordAuthentication no
KbdInteractiveAuthentication no
EOF
  if ! sshd -t || passwords_allowed; then
    undo
    fail "SSH on this server has settings of its own that still allow passwords, so nothing was changed. Look for PasswordAuthentication in /etc/ssh/sshd_config."
  fi
  reload_ssh || {
    undo
    fail "SSH did not take the new settings, so nothing was changed."
  }
}

passwords_on() {
  [ -f "$SSH_FILE" ] || fail "Podnest did not switch passwords off on this server."
  rm -f "$SSH_FILE"
  reload_ssh
}

keep() {
  if [ ! -f "$STATE/pending" ]; then
    [ ! -f "$STATE/taken-back" ] || fail "The time was over, so the change was already taken back. Make it again, and confirm it sooner."
    fail "No change waits to be kept."
  fi
  read -r kind since _ <"$STATE/pending"
  # Not the second of the change itself, because a sign-in then may have come before it.
  new=$(sign_ins "@$((since + 1))" | awk '$2 !~ /^127\./ && $2 != "::1"')
  case $kind in
    firewall)
      # On other servers Podnest's own new sign-in proves it. Here only the owner's does.
      if [ -z "$new" ] && [ -n "$(ssh_ports)" ]; then
        fail "First make sure that you can still get in: open a new terminal, sign in to the server over SSH, and then keep the change."
      fi
      mkdir -p "$SETTINGS"
      cat >"$UNITS/podnest-safety-firewall.service" <<EOF
[Unit]
Description=The firewall that was switched on in Podnest
DefaultDependencies=no
Wants=network-pre.target
Before=network-pre.target shutdown.target
After=nftables.service
Conflicts=shutdown.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/bin/env nft -f $SETTINGS/firewall.nft

[Install]
WantedBy=sysinit.target
EOF
      # After a power cut, an empty file would load as no firewall, without an error.
      cp "$STATE/firewall.new" "$SETTINGS/firewall.new"
      sync "$SETTINGS/firewall.new"
      mv "$SETTINGS/firewall.new" "$SETTINGS/firewall.nft"
      systemctl daemon-reload
      systemctl -q enable podnest-safety-firewall.service
      ;;
    passwords)
      working_keys "@$((since + 1))" | grep -q . ||
        fail "First make sure that you can still get in: open a new terminal, sign in to the server with your SSH key, and then keep the change."
      ;;
  esac
  rm -f "$STATE/pending" "$STATE/firewall.new"
  systemctl stop podnest-safety-timer.timer 2>/dev/null || true
}

take_back() {
  [ -f "$STATE/pending" ] || fail "No change waits to be taken back."
  undo
}

refresh_updates() {
  need_apt
  apt_get update
  touch "$STATE/updates-checked"
}

install_updates() {
  need_apt
  # Ends what an earlier try left half done, such as when the server lost power.
  DEBIAN_FRONTEND=noninteractive dpkg --force-confdef --force-confold --configure -a 9>&-
  refresh_updates
  # A new Docker restarts all apps, so without a yes each of its parts stays at its version.
  pins=$(mktemp -d)
  trap 'rm -r "$pins"' EXIT
  cp /etc/apt/preferences.d/* "$pins/" 2>/dev/null || true
  if [ "$DOCKER_TOO" != yes ]; then
    for name in $DOCKER_PACKAGES; do
      version=$(dpkg-query -W -f '${db:Status-Status} ${Version}' "$name" 2>/dev/null) || continue
      [ "${version%% *}" = installed ] || continue
      printf 'Package: %s\nPin: version %s\nPin-Priority: 1001\n\n' "$name" "${version#* }" >>"$pins/000-podnest"
    done
  fi
  apt_get -o Dir::Etc::PreferencesParts="$pins" -y --with-new-pkgs upgrade
  # In case a package cleared the rules while it was installed.
  if [ -f "$SETTINGS/firewall.nft" ] && ! nft list table $TABLE >/dev/null 2>&1; then
    nft -f "$SETTINGS/firewall.nft"
  fi
}

automatic_updates() { # 1 or 0
  need_apt
  [ "$1" = 0 ] || has unattended-upgrade || install_package unattended-upgrades
  cat >/etc/apt/apt.conf.d/90podnest-safety <<EOF
// Written by Podnest. Security updates install themselves; the server never restarts by itself.
APT::Periodic::Update-Package-Lists "1";
APT::Periodic::Unattended-Upgrade "$1";
Unattended-Upgrade::Automatic-Reboot "false";
// A new version of these restarts every app, so a person has to ask for it.
Unattended-Upgrade::Package-Blacklist { "docker"; "containerd"; "runc"; };
EOF
}

GUARD_FILE=/etc/fail2ban/jail.d/podnest-safety.local

# Podnest itself signs in often and from one address, which must never be blocked.
own_address() { sign_ins "-1 day" | awk -v own="$OWN_KEY" 'own != "" && $3 == own { print $2; exit }'; }

guard_on() {
  own=$(own_address)
  ports=$(ssh_ports | paste -sd, -)
  [ -n "$ports" ] || fail "No SSH server runs on this server, so there is nothing to guard."
  # Before the program, because on Debian 12 its first start fails without "systemd".
  mkdir -p "${GUARD_FILE%/*}"
  cat >"$GUARD_FILE" <<EOF
# Written by Podnest.
[sshd]
enabled = true
backend = systemd
port = $ports
maxretry = $TRIES
findtime = 10m
bantime = ${BAN_MINUTES}m
ignoreip = 127.0.0.1/8 ::1 $own
EOF
  if has nft; then echo "banaction = nftables" >>"$GUARD_FILE"; fi
  if ! has fail2ban-client; then
    echo yes >"$STATE/guard-installed"
    install_package fail2ban python3-systemd
  fi
  systemctl -q enable fail2ban
  systemctl restart fail2ban
  tries=0
  until fail2ban-client status sshd >/dev/null 2>&1; do
    tries=$((tries + 1))
    [ "$tries" -le 20 ] || fail "Fail2ban does not start on this server. See: journalctl -u fail2ban"
    sleep 1
  done
}

guard_off() {
  rm -f "$GUARD_FILE"
  if [ -f "$STATE/guard-installed" ]; then
    systemctl -q disable --now fail2ban
  elif has fail2ban-client; then
    # It was there before Podnest, so it goes on with its own settings.
    systemctl try-restart fail2ban
  fi
}

# Its usual port, 8080, is often taken.
CROWDSEC_PORT=18732

crowdsec_firewall() { # key
  cat >"$CROWDSEC/bouncers/crowdsec-firewall-bouncer.yaml.local" <<EOF
# Written by Podnest. Its rules are in tables of their own, "crowdsec" and "crowdsec6".
mode: nftables
api_url: http://127.0.0.1:$CROWDSEC_PORT/
api_key: $1
prometheus:
  enabled: false
EOF
}

# One by one, because after a failed installation only one of them may be there. This removes its
# firewall tables, so whoever was blocked gets in again.
crowdsec_stop() {
  for service in crowdsec-firewall-bouncer crowdsec; do
    systemctl -q disable --now "$service" 2>/dev/null || stopped=no
  done
  [ -z "${stopped-}" ]
}

# After a failed installation. What is left would look like ours when the owner installs one later.
crowdsec_forget() {
  has cscli || has crowdsec-firewall-bouncer || {
    rm -f "$CROWDSEC/online_api_credentials.yaml" "$CROWDSEC/config.yaml.local" "$CROWDSEC_OURS" \
      "$CROWDSEC/parsers/s02-enrich/podnest.yaml" "$CROWDSEC/bouncers/crowdsec-firewall-bouncer.yaml.local"
    # Only empty folders.
    rmdir "$CROWDSEC/parsers/s02-enrich" "$CROWDSEC/parsers" "$CROWDSEC/bouncers" "$CROWDSEC" 2>/dev/null || true
  }
}

crowdsec_on() {
  ! other_crowdsec || fail "CrowdSec, or a part of it, was already on this server, so Podnest leaves it alone. If it is not used any more, remove it and the folder $CROWDSEC first."
  [ -n "$(ssh_ports)" ] || fail "No SSH server runs on this server, so there is nothing to guard."
  if ! has cscli; then
    need_apt
    apt_get update
    # Newer ones from other places ask its makers for an account while they are installed.
    case $(apt-cache policy crowdsec | awk '$1 == "Candidate:" { print $2 }') in
      1.4.*) ;;
      *) fail "This works only with the CrowdSec that comes with Debian 12 and 13 and with Ubuntu 24.04." ;;
    esac
  fi

  # All of this before it is installed, because it starts at once.
  mkdir -p "$CROWDSEC/bouncers" "$CROWDSEC/parsers/s02-enrich"
  # Only what SSH itself wrote. Other programs could pretend lines in /var/log.
  cat >"$CROWDSEC_OURS" <<EOF
source: journalctl
journalctl_filter: ["_SYSTEMD_UNIT=ssh.service"]
labels:
  type: syslog
EOF
  # An account with its makers would be here. While the file is there and names none, nobody makes
  # one, and CrowdSec sends nothing out.
  echo "# Written by Podnest: no account, so nothing is sent." >"$CROWDSEC/online_api_credentials.yaml"
  cat >"$CROWDSEC/config.yaml.local" <<EOF
# Written by Podnest.
db_config:
  use_wal: true
prometheus:
  enabled: false
crowdsec_service:
  acquisition_path: $CROWDSEC_OURS
api:
  server:
    listen_uri: 127.0.0.1:$CROWDSEC_PORT
EOF
  own=$(own_address)
  cat >"$CROWDSEC/parsers/s02-enrich/podnest.yaml" <<EOF
name: podnest/own-address
description: "Podnest itself is never blocked"
whitelist:
  reason: "Podnest"
  ip: ["127.0.0.1"${own:+, \"$own\"}]
EOF
  (umask 077 && crowdsec_firewall none)
  has cscli && has crowdsec-firewall-bouncer || install_package crowdsec crowdsec-firewall-bouncer nftables || {
    crowdsec_stop || true
    crowdsec_forget
    fail "CrowdSec could not be installed, so it blocks nothing."
  }

  cscli bouncers delete podnest >/dev/null 2>&1 || true
  key=$(cscli -o raw bouncers add podnest 2>/dev/null) || {
    crowdsec_stop || true
    fail "CrowdSec did not take the settings. See: /var/log/crowdsec.log"
  }
  crowdsec_firewall "$key"
  systemctl -q enable crowdsec crowdsec-firewall-bouncer
  systemctl restart crowdsec && systemctl restart crowdsec-firewall-bouncer || {
    crowdsec_stop || true
    fail "CrowdSec does not start on this server. See: journalctl -u crowdsec -u crowdsec-firewall-bouncer"
  }
}

crowdsec_off() {
  own_crowdsec || fail "Podnest did not switch CrowdSec on on this server."
  crowdsec_stop || fail "CrowdSec could not be stopped. See: journalctl -u crowdsec -u crowdsec-firewall-bouncer"
}

unban() {
  found=no
  if has fail2ban-client; then
    # It says how many addresses it let in again.
    case $(timeout 30 fail2ban-client set sshd unbanip "$ADDRESS" 2>/dev/null) in
      '' | 0) ;;
      *) found=yes ;;
    esac
  fi
  if own_crowdsec && crowdsec_blocks | grep -qxF -- "$ADDRESS"; then
    timeout 30 cscli decisions delete --ip "$ADDRESS" >/dev/null 2>&1 || fail "CrowdSec did not let the address in again."
    found=yes
  fi
  [ "$found" = yes ] || fail "This address is not blocked."
}

exec 9>"$STATE/lock"
flock -w 60 9 || fail "Another change is still running on this server."
none_waits
$DO
