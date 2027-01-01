# Asks for some pages, one after the other, and prints the place in the list and the status of each
# that answers in time. `nc` and not `wget`, because that follows redirects and opens other pages.
port=$1 end=$(($(date +%s) + $2)) host=$3 agent=$4
shift 4
export host agent path number
ip=$(ip -4 -o addr show eth0 | awk '{ sub("/.*", "", $4); print $4; exit }')
number=0
for path; do
  [ "$(date +%s)" -lt "$end" ] || break
  timeout 5 nc "$ip" "$port" -e sh -c '
    printf "GET %s HTTP/1.1\r\nHost: %s\r\nUser-Agent: %s\r\nAccept: text/html\r\n" "$path" "$host" "$agent"
    printf "X-Forwarded-Proto: https\r\nX-Forwarded-Host: %s\r\nConnection: close\r\n\r\n" "$host"
    read -r version status rest
    echo "$number $status" >&2
    cat >/dev/null' 2>&1
  number=$((number + 1))
done
exit 0
