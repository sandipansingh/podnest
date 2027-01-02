# Lets only some addresses reach the ports of databases that are open to the internet. Runs as root on
# the server itself. RULES is the file for nft, or empty if no database has such a list. A long one comes
# in parts, from PART 0 on, and only after the one with LAST it counts.
#
# Docker sends what comes to such a port on to the container before any usual rule of a firewall. So
# these rules look at it earlier, in a table of their own. Docker never touches that, also not when it
# starts again. After a start of the server, they are there before Docker.
set -eu
umask 022
export LC_ALL=C PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
FOLDER=/etc/podnest-databases
UNIT=podnest-databases.service
UNITS=/etc/systemd/system
TABLE="inet podnest_databases"

has() { command -v "$1" >/dev/null 2>&1; }
systemd() { [ ! -d /run/systemd/system ] || systemctl "$@"; }

if [ -z "$RULES" ]; then
  if [ -f "$UNITS/$UNIT" ]; then
    systemd -q disable "$UNIT" 2>/dev/null || true
    rm -f "$UNITS/$UNIT"
    systemd daemon-reload
  fi
  rm -rf "$FOLDER"
  if has nft && nft list table $TABLE >/dev/null 2>&1; then nft delete table $TABLE; fi
  exit 0
fi

if ! has nft && has apt-get; then
  # Over SSH, this script comes in as input, which the programs of a package must not read away.
  apt_get() { DEBIAN_FRONTEND=noninteractive apt-get -qq -o DPkg::Lock::Timeout=60 "$@" </dev/null >&2; }
  apt_get update && apt_get install -y --no-install-recommends nftables
fi
has nft || { echo "This server has no nftables. Install it first." >&2; exit 1; }

mkdir -p "$FOLDER"
[ "$PART" != 0 ] || : >"$FOLDER/new.nft"
printf '%s' "$RULES" >>"$FOLDER/new.nft"
[ -n "${LAST:-}" ] || exit 0
# After a power cut, an empty file would load as no rules, without an error.
sync "$FOLDER/new.nft"
# All of it counts at once, so there is no moment without rules.
nft -f "$FOLDER/new.nft" || { echo "This server does not support these firewall rules." >&2; exit 1; }
mv "$FOLDER/new.nft" "$FOLDER/ports.nft"

[ -d "$UNITS" ] || exit 0
cat >"$FOLDER/unit" <<EOF
[Unit]
Description=Which addresses reach the databases of Podnest
DefaultDependencies=no
Wants=network-pre.target
Before=network-pre.target docker.service shutdown.target
After=nftables.service
Conflicts=shutdown.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/bin/env nft -f $FOLDER/ports.nft

[Install]
WantedBy=sysinit.target
EOF
if ! cmp -s "$FOLDER/unit" "$UNITS/$UNIT"; then
  cp "$FOLDER/unit" "$UNITS/$UNIT"
  systemd daemon-reload
fi
systemd -q enable "$UNIT"
