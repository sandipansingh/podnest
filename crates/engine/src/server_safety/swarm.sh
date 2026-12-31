# Which servers are in the same Docker Swarm: SWARM4 and SWARM6, one address per line. Both empty: none.
# It changes nothing else, so it needs no way back. It may run while a change waits to be kept.
set -eu
mkdir -p "$STATE" "$SETTINGS"
chmod 700 "$STATE"
exec 9>"$STATE/lock"
flock -w 20 9 || { echo "Another change is still running on this server." >&2; exit 1; }

rules_for() { # family, addresses
  [ -n "$2" ] || return 0
  from="$1 saddr { $(printf '%s\n' "$2" | paste -sd, -) }"
  echo "$from meta l4proto 50 accept" # ESP
  echo "$from tcp dport { 2377, 7946 } accept"
  echo "$from udp dport 7946 accept"
  # Anybody can fake the sender of a UDP packet, so the network of containers gets in only after it
  # came out of ESP. An overlay without encryption, which Podnest never makes, stops working here.
  echo "$from meta secpath exists udp dport 4789 accept"
}
{ rules_for ip "$SWARM4"; rules_for ip6 "$SWARM6"; } >"$SETTINGS/swarm.new"
sync "$SETTINGS/swarm.new"

# The mark is there until the rules count, so after a stop in the middle the next call goes on.
loading="$STATE/swarm-loading"
before=$SWARM_RULES
[ -f "$before" ] || before=/dev/null
if ! cmp -s "$SETTINGS/swarm.new" "$before"; then
  : >"$loading"
  [ ! -f "$SWARM_RULES" ] || cp "$SWARM_RULES" "$SETTINGS/swarm.old"
  if [ -s "$SETTINGS/swarm.new" ]; then mv "$SETTINGS/swarm.new" "$SWARM_RULES"; else rm -f "$SWARM_RULES"; fi
fi
rm -f "$SETTINGS/swarm.new"

# A firewall from before Podnest knew about Swarms does not read the file yet.
now=
waiting=
[ ! -f "$STATE/pending" ] || read -r waiting _ <"$STATE/pending"
for file in "$SETTINGS/firewall.nft" "$STATE/firewall.new"; do
  [ -f "$file" ] || continue
  # One that never came to count, or was taken back, must not start to count here.
  [ "$file" != "$STATE/firewall.new" ] || [ "$waiting" = firewall ] || continue
  if ! grep -qF "$SWARM_RULES" "$file"; then
    sed "s|^    drop\$|    $READ_SWARM\n    drop|" "$file" >"$file.swarm"
    : >"$loading"
    # After a power cut, an empty file would load as no firewall, without an error.
    sync "$file.swarm"
    mv "$file.swarm" "$file"
  fi
  # While the second one waits to be kept, it is the one that counts.
  now=$file
done

# All of it counts at once, so there is no moment without rules.
if [ -f "$loading" ] && [ -n "$now" ] && has nft && nft list table $TABLE >/dev/null 2>&1; then
  nft -f "$now" || {
    # Without this, the next start of the server would have no firewall.
    if [ -f "$SETTINGS/swarm.old" ]; then mv "$SETTINGS/swarm.old" "$SWARM_RULES"; else rm -f "$SWARM_RULES"; fi
    rm -f "$loading"
    echo "This server does not support these firewall rules." >&2
    exit 1
  }
fi
rm -f "$SETTINGS/swarm.old" "$loading"
