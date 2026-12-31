# Takes back a change that nobody confirmed. It stays on the server and runs there by itself, when
# the time is over or when the server starts, so it needs neither Podnest nor a connection.
export LC_ALL=C PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
STATE=/var/lib/podnest-safety
KEPT=/etc/podnest-safety/firewall.nft
SSH_FILE=/etc/ssh/sshd_config.d/00-podnest-safety.conf

if [ "${LOCKED:-}" != yes ]; then
  exec 9>"$STATE/lock"
  flock 9
fi
[ -f "$STATE/pending" ] || exit 0
read -r kind _ <"$STATE/pending"
case $kind in
  firewall)
    # An open server is better than a locked one.
    [ -f "$KEPT" ] && nft -f "$KEPT" ||
      ! nft list table inet podnest_safety >/dev/null 2>&1 ||
      nft delete table inet podnest_safety || exit 1
    ;;
  passwords)
    rm -f "$SSH_FILE" || exit 1
    # Without waiting, because at the start of the server SSH may still wait for others.
    systemctl --no-block try-reload-or-restart ssh.service 2>/dev/null ||
      systemctl --no-block try-reload-or-restart sshd.service || exit 1
    ;;
esac
rm -f "$STATE/pending" "$STATE/firewall.new"
[ "${LOCKED:-}" = yes ] || echo "$kind" >"$STATE/taken-back"
systemctl --no-block stop podnest-safety-timer.timer 2>/dev/null
exit 0
