# Runs in the network of Caddy's container with the server's own programs, while Caddy changes from
# one config to the next. Arguments: a port that only the old config listens on, then pairs of a
# port that visitors use and the one that only the new config listens on. Without any, it only takes
# away what one that was killed has left.
#
# From the moment the new config listens, new connections go to it. The old one answers those it has
# already. When it is gone, nothing leads anywhere else any more. So whatever stops this early, and
# whichever config comes next, the usual ports work.
set -eu
PATH=$PATH:/usr/sbin:/sbin
chain=PODNEST-NEXT-$$
old=${1:-}; [ $# = 0 ] || shift
pairs=$*

# Listeners stand at the top of these lists, so a server with many visitors is no more work.
listens() {
  end=$(printf %04X "$1")
  for list in /proc/net/tcp /proc/net/tcp6; do
    [ -r "$list" ] || continue
    while read -r _ here _ state _; do
      case "$state" in st) continue ;; 0A) ;; *) break ;; esac
      case "$here" in *:"$end") return 0 ;; esac
    done < "$list"
  done
  return 1
}
new_listens() {
  for pair in $pairs; do listens "${pair#*:}" || return 1; done
}

nat() { "$ip" -w 10 -t nat "$@"; }
remove() {
  nat -D PREROUTING -j "$1" || true
  nat -F "$1" || true
  nat -X "$1"
}
clean() {
  for ip in $ready; do remove "$chain" || exit 1; done
  echo clean >&3
}
ready=
exec 3>&1
trap 'clean >/dev/null 2>&1' EXIT
trap 'exit 1' HUP INT TERM

# One that was killed could not do this itself.
for ip in iptables ip6tables; do
  for left in $(nat -S 2>/dev/null | sed -n 's/^-N \(PODNEST-NEXT-[0-9]*\)$/\1/p'); do
    remove "$left" >&2
  done
done
[ -n "$old" ] || exit 0

# All is made now, so that in the moment of the change one short command is left. Only connections
# that start then are led. The rest belongs to the old config.
fill() {
  for pair in $pairs; do
    nat -A "$chain" -p tcp --syn --dport "${pair%:*}" -j REDIRECT --to-ports "${pair#*:}"
  done
}
ip=iptables
nat -N "$chain"
ready=$ip
fill
# Most networks of containers have no IPv6.
ip=ip6tables
if nat -N "$chain" 2>/dev/null; then
  ready="$ready $ip"
  fill
fi
echo ready

turns=0
until new_listens; do
  turns=$((turns + 1))
  [ $turns -lt 3000 ] || exit 0
  sleep 0.01
done
for ip in $ready; do nat -A PREROUTING -j "$chain"; done
turns=0
misses=0
# The list may change while it is read, so one look that misses a port means nothing.
while [ $misses -lt 3 ]; do
  turns=$((turns + 1))
  [ $turns -lt 1000 ] || exit 0
  if listens "$old" && new_listens; then misses=0; else misses=$((misses + 1)); fi
  sleep 0.05
done
