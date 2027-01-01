# Shared by report.sh and change.sh. Runs as root on a Debian or Ubuntu server.
# The settings above this line come from script.rs.
umask 022
export LC_ALL=C PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

STATE=/var/lib/podnest-safety  # what is being changed, and how to take it back
SETTINGS=/etc/podnest-safety   # what the owner keeps
TABLE="inet podnest_safety"
# Which servers of the same Docker Swarm come through the firewall. The rules read it, so a new one,
# an older one that comes back and a start of the server all use the same. "*": it need not be there.
SWARM_RULES=$SETTINGS/swarm.rules
READ_SWARM="include \"$SWARM_RULES*\""
SSH_FILE=/etc/ssh/sshd_config.d/00-podnest-safety.conf

has() { command -v "$1" >/dev/null 2>&1; }

# What the SSH server really uses, for one user. Later files and "Match" blocks are counted.
sshd_says() { # user
  mkdir -p /run/sshd
  sshd -T -C "user=$1,host=outside.example,addr=203.0.113.1" 2>/dev/null
}

# Every port where an SSH server listens, not counting those only for this server itself.
ssh_ports() {
  {
    ss -Hltnp 2>/dev/null | awk '/"(sshd|dropbear)"/ { print $4 }'
    # systemd may listen for it, as on Ubuntu 24.04.
    if [ "$(systemctl is-active ssh.socket 2>/dev/null)" = active ]; then
      systemctl show ssh.socket -p Listen --value | awk '/Stream/ { print $1 }'
    fi
  } | grep -v -e '^127\.' -e '^\[::1\]' | sed 's/.*://' | grep -x '[0-9][0-9]*' | sort -nu
}

# The users who may sign in and administer the server, one per line.
admins() {
  getent passwd | awk -F: '$3 == 0 { print $1 }'
  for group in sudo admin wheel; do
    getent group "$group" | cut -d: -f4 | tr ',' '\n'
  done | sed '/^$/d' | sort -u
}

# The fingerprints of the keys that may sign in as this user and do everything. A key that may run
# only one command, such as for backups, does not help an owner who is locked out.
keys_of() { # user
  home=$(getent passwd "$1" | cut -d: -f6)
  for file in $(sshd_says "$1" | awk '$1 == "authorizedkeysfile" { $1 = ""; print }'); do
    case $file in
      none) continue ;;
      /*) ;;
      *) file="$home/$file" ;;
    esac
    # Paths may hold %h and %u.
    file=$(printf %s "$file" | sed -e "s|%h|$home|g" -e "s|%u|$1|g")
    [ ! -f "$file" ] || grep -vi 'command=' "$file" | ssh-keygen -lf - 2>/dev/null | awk '{ print $2 }'
  done
}

# Sign-ins since a time, newest first: user, address, fingerprint ("-" for a password). Only root can
# write these lines, so nobody else on the server can pretend one.
sign_ins() { # since
  timeout 30 journalctl -q -r -o cat --since "$1" _UID=0 -t sshd -t sshd-session 2>/dev/null |
    awk '$1 == "Accepted" && $3 == "for" && $5 == "from" {
      print $4, $6, ($2 == "publickey" && $NF ~ /^SHA256:/) ? $NF : "-" }'
}

# Keys that signed in as an administrator and may still do so: user, fingerprint. Podnest's own key
# does not count, because the owner cannot use it.
working_keys() { # since
  admins=$(admins)
  sign_ins "$1" | awk -v own="$OWN_KEY" '$3 != "-" && $3 != own && !seen[$1 $3]++ { print $1, $3 }' |
    head -50 | while read -r user key; do
      printf '%s\n' "$admins" | grep -qxF -- "$user" || continue
      ! keys_of "$user" | grep -qxF -- "$key" || echo "$user $key"
    done
}

passwords_allowed() { # exit code 0 if anybody who can sign in may use a password
  for user in $(getent passwd | awk -F: '$7 !~ /(nologin|false|sync|shutdown|halt)$/ { print $1 }' | head -200); do
    said=$(sshd_says "$user")
    if printf '%s\n' "$said" | grep -qx -e 'passwordauthentication yes' -e 'kbdinteractiveauthentication yes'; then
      return 0
    fi
  done
  return 1
}

CROWDSEC=/etc/crowdsec
# Podnest writes this file before it installs CrowdSec. It goes when somebody purges the package.
CROWDSEC_OURS=$CROWDSEC/podnest.yaml
own_crowdsec() { has cscli && [ -f "$CROWDSEC_OURS" ]; }

# Any part of one that somebody else installed: also only the part that blocks, which may ask a
# CrowdSec on another server, or settings that a removed one left, with an account in them.
other_crowdsec() {
  [ ! -f "$CROWDSEC_OURS" ] && { has cscli || has crowdsec-firewall-bouncer || [ -e "$CROWDSEC" ]; }
}

# The addresses that it blocks now.
crowdsec_blocks() {
  timeout 30 cscli decisions list -o raw 2>/dev/null | awk -F, '$3 ~ /^Ip:/ { print substr($3, 4) }' |
    sort -u
}

# Another program that looks after the firewall.
other_firewall() {
  if has ufw && ufw status 2>/dev/null | grep -q '^Status: active'; then echo ufw; fi
  if [ "$(systemctl is-active firewalld 2>/dev/null)" = active ]; then echo firewalld; fi
}

# The programs that all apps run on. A new version restarts every app.
DOCKER_PACKAGES="docker-ce docker-ce-cli docker-ce-rootless-extras docker-compose-plugin docker-buildx-plugin docker.io containerd.io containerd runc"
