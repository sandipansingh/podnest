# Tells how safe a server is. It changes nothing. Each line is a word, a tab, and the values.

say() { (IFS='	'; echo "$*"); }

[ ! -r /etc/os-release ] || say system "$(. /etc/os-release && echo "${PRETTY_NAME:-Linux}")"
[ ! -d /run/systemd/system ] || say systemd
if has apt-get && has dpkg-query; then say apt; fi

# --- SSH
for port in $(ssh_ports); do say ssh_port "$port"; done
if has sshd && [ -n "$(sshd_says root)" ]; then
  if passwords_allowed; then say passwords yes; else say passwords no; fi
  say root_login "$(sshd_says root | awk '$1 == "permitrootlogin" { print $2 }')"
fi
[ ! -f "$SSH_FILE" ] || say ssh_managed
working_keys "-90 days" | while read -r user key; do say working_key "$user" "$key"; done

# --- What others can reach
ss -Hltunp 2>/dev/null | awk -v OFS='\t' '
  { proto = $1; address = $5; port = address; sub(/.*:/, "", port); sub(/:[^:]*$/, "", address)
    program = "-"; if (match($0, /users:\(\("[^"]*"/)) program = substr($0, RSTART + 9, RLENGTH - 10)
    print "listen", proto, address, port, program }'
if has docker; then
  timeout 10 docker ps --format '{{.Names}}	{{.Ports}}' 2>/dev/null | sed 's/^/docker	/'
fi
for name in $(other_firewall); do say other_firewall "$name"; done
if has nft && nft list table $TABLE >/dev/null 2>&1; then
  say firewall on
  nft -n list table $TABLE | awk -v OFS='\t' '/comment "named"/ { print "allowed", $1, $3 }'
fi

# --- Fail2ban
if has fail2ban-client; then
  say guard_installed
  if jail=$(fail2ban-client status sshd 2>/dev/null); then
    say guard on
    for address in $(printf '%s\n' "$jail" | sed -n 's/.*Banned IP list://p'); do say banned "$address"; done
  fi
fi

# --- CrowdSec
if own_crowdsec; then
  if [ "$(systemctl is-active crowdsec-firewall-bouncer)" = active ]; then
    say crowdsec on
    for address in $(crowdsec_blocks | head -500); do say crowdsec_banned "$address"; done
  fi
elif other_crowdsec; then
  say crowdsec other
fi

# --- Updates
if has apt-get; then
  checked=0
  for file in "$STATE/updates-checked" /var/lib/apt/periodic/update-success-stamp /var/lib/apt/lists/partial; do
    at=$(stat -c %Y "$file" 2>/dev/null || echo 0)
    [ "$at" -le "$checked" ] || checked=$at
  done
  say updates_checked "$checked"
  if found=$(timeout 60 apt-get -s -o Debug::NoLocking=1 --with-new-pkgs upgrade 2>/dev/null); then
    printf '%s\n' "$found" | awk -v OFS='\t' -v docker=" $DOCKER_PACKAGES " '
      $1 == "Inst" && $3 ~ /^\[/ {
        old = $3; gsub(/[][]/, "", old); new = $4; sub(/^\(/, "", new)
        print "update", $2, old, new, ($0 ~ /[Ss]ecurity/) ? "security" : "-", index(docker, " " $2 " ") ? "docker" : "-" }'
  else
    say updates_unknown
  fi
  if [ "$(apt-config dump APT::Periodic::Unattended-Upgrade 2>/dev/null)" = 'APT::Periodic::Unattended-Upgrade "1";' ] &&
    has unattended-upgrade; then
    say automatic_updates
  fi
fi
[ ! -e /run/reboot-required ] || say restart_needed

# --- A change that waits for its owner
if [ -f "$STATE/pending" ]; then say pending "$(cat "$STATE/pending")"; fi
say end
