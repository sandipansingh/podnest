# Starts change.sh as a program of its own and waits up to 20 seconds for it. Asking again with the
# same ID only waits, so a lost connection or a new start of engine never makes a change twice.
# Prints how it ended ("running", "lost" or its exit code), then the end of what it wrote.
UNIT=podnest-safety-change

if [ ! -d /run/systemd/system ]; then
  echo 64
  echo "This works only on servers with systemd, such as Ubuntu and Debian."
  exit 0
fi
mkdir -p "$STATE"
chmod 700 "$STATE"
if [ "$(cat "$STATE/change.id" 2>/dev/null)" != "$ID" ]; then
  if systemctl -q is-active "$UNIT"; then
    echo 64
    echo "Another change is still running on this server."
    exit 0
  fi
  rm -f "$STATE/change.result"
  printf '%s\n' "$CHANGE" >"$STATE/change.sh"
  echo "$ID" >"$STATE/change.id"
  systemd-run -q --collect --unit="$UNIT" sh -c \
    "sh $STATE/change.sh >$STATE/change.log 2>&1; echo \$? >$STATE/change.new; mv $STATE/change.new $STATE/change.result" ||
    exit 1
fi
seconds=0
while [ ! -f "$STATE/change.result" ] && systemctl -q is-active "$UNIT" && [ "$seconds" -lt 20 ]; do
  sleep 1
  seconds=$((seconds + 1))
done
if [ -f "$STATE/change.result" ]; then
  cat "$STATE/change.result"
elif systemctl -q is-active "$UNIT"; then
  echo running
else
  echo lost
fi
tail -c 3000 "$STATE/change.log" 2>/dev/null
exit 0
