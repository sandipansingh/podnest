# Runs in the network of Caddy's container with the server's own programs, while Caddy changes from
# one config to the next. Arguments: a port that only the old config listens on, then pairs of a
# port that visitors use and the one that only the new config listens on.
#
# From the moment the new config listens, new connections go to it. The old one answers those it has
# already. When it is gone, nothing leads anywhere else any more. So whatever stops this early, and
# whichever config comes next, the usual ports work.
set -eu
PATH=$PATH:/usr/sbin:/sbin
chain=PODNEST-NEXT-$$
old=$1; shift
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
clean() {
  for ip in $ready; do
    nat -D PREROUTING -j "$chain" || true
    nat -F "$chain" || true
    nat -X "$chain" || true
  done
}
ready=
trap 'clean >/dev/null 2>&1' EXIT
trap 'exit 1' HUP INT TERM
ip=iptables; ready=$ip
nat -N "$chain"
nat -A PREROUTING -j "$chain"
# Most networks of containers have no IPv6.
ip=ip6tables
if nat -N "$chain" 2>/dev/null; then
  ready="$ready $ip"
  nat -A PREROUTING -j "$chain"
fi
echo ready

turns=0
until new_listens; do
  turns=$((turns + 1))
  [ $turns -lt 3000 ] || exit 0
  sleep 0.01
done
for ip in $ready; do
  {
    echo '*nat'
    for pair in $pairs; do
      # Only what starts now. The rest belongs to the old config.
      echo "-A $chain -p tcp --syn --dport ${pair%:*} -j REDIRECT --to-ports ${pair#*:}"
    done
    echo COMMIT
  } | "$ip-restore" -w 10 --noflush
done
turns=0
while listens "$old" && new_listens; do
  turns=$((turns + 1))
  [ $turns -lt 1000 ] || exit 0
  sleep 0.05
done
