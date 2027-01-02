# Shared by the scripts that put a copy into MySQL or MariaDB, and runs before anything is removed.

# The longest line of the copy in $1. A command with rows is one line. All letters are made the same,
# because `wc` leaves some out.
longest_line() {
    gzip -dc "$1" | LC_ALL=C tr -c '\n' x | LC_ALL=C wc -L
}

# Fails with the reason if the server cannot take a command with a line of $1 bytes. $2 is the most that
# it takes. MariaDB writes the beginning of a command on a line of its own: a few words, and the name of
# the table with at most 64 letters.
fits() {
    local longest=$(($1 + 1024)) most=$2 mb=1048576 from=/sys/fs/cgroup end='Nothing was changed.'
    local size=$(($1 / 1048576 + 1)) limit swap used=0 free=0 name value rest
    if [ "$longest" -ge "$most" ]; then
        echo "A row of the copy needs $size MB in one command, and this database takes $((most / mb))" \
            "MB. Raise its setting max_allowed_packet, up to 1G, and try again. $end" >&2
        return 1
    fi
    # Usual rows need no memory worth a look.
    [ "$longest" -gt $((16 * mb)) ] || return 0
    # The limit of the container. Without one that can be read, there is nothing to compare.
    if [ -r "$from/memory.max" ]; then
        limit=$(< "$from/memory.max")
        swap=$(cat "$from/memory.swap.max" 2> /dev/null || echo 0)
    elif [ -r "$from/memory/memory.limit_in_bytes" ]; then
        from+=/memory
        limit=$(< "$from/memory.limit_in_bytes")
        swap=$(cat "$from/memory.memsw.limit_in_bytes" 2> /dev/null || echo "$limit")
        swap=$((swap - limit))
    else
        return 0
    fi
    [ "$limit" != max ] && [ "$limit" -lt $((1 << 50)) ] || return 0
    while read -r name value rest; do
        case $name in anon | total_rss) used=$value ;; esac
    done < "$from/memory.stat"
    while read -r name value rest; do
        [ "$name" != SwapFree: ] || free=$((value * 1024))
    done < /proc/meminfo
    if [ "$swap" = max ] || [ "$swap" -gt "$free" ]; then swap=$free; fi
    # Measured with MySQL 8.4 and MariaDB 11.8: the server takes 6 times the command, its client and
    # `sed` 2 times each. Without that much, Linux ends the server in the middle.
    if [ $((used + 10 * longest)) -gt $((limit + swap)) ]; then
        echo "A row of the copy has $size MB, and this database has too little memory to take it back." \
            "Give it at least $(((used + 10 * longest) / mb + 1)) MB, and try again. $end" >&2
        return 1
    fi
}

