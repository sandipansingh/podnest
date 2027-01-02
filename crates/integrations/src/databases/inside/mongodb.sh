# Runs in a container that a person described, as the user of its image. $1 says what to do.
set -e

# A setting of the image, which can also be the name of a file.
setting() {
    eval "value=\${$1:-} file=\${$1_FILE:-}"
    if [ -z "$value" ] && [ -n "$file" ]; then value=$(cat "$file"); fi
    printf '%s' "$value"
}
PODNEST_USER=$(setting MONGO_INITDB_ROOT_USERNAME)
PODNEST_PASSWORD=$(setting MONGO_INITDB_ROOT_PASSWORD)
export PODNEST_USER PODNEST_PASSWORD
# In YAML, only this sign means something between two of it.
config="password: '$(printf '%s' "$PODNEST_PASSWORD" | sed "s/'/''/g")'"

# A project can choose another port. The server is not always the first process.
port_of_server() {
    for one in /proc/[0-9]*/cmdline; do
        words=$(tr '\0' '\n' 2> /dev/null < "$one") || continue
        case ${words%%
*} in
        mongod | */mongod)
            printf '%s\n' "$words" | sed -n -e 's/^--port=//p' -e '/^--port$/{n;p;}' | tail -n 1
            return
            ;;
        esac
    done 2> /dev/null
}
port=$(port_of_server)
port=${port:-27017}

# Old versions have another shell, which reads variables in its own way.
if command -v mongosh > /dev/null; then
    js() { HOME=/tmp mongosh --quiet --norc --port "$port" "$@"; }
else
    js() { HOME=/tmp mongo --quiet --norc --port "$port" "$@"; }
fi
begin='var get = function (name) {
    return typeof process === "undefined" ? _getEnv(name) : process.env[name] || ""; };
var admin = db.getSiblingDB("admin");
if (get("PODNEST_USER") && !admin.auth(get("PODNEST_USER"), get("PODNEST_PASSWORD"))) quit(1);'

# A program that gets the password from a file which is never on the disk.
tool() {
    program=$1
    shift
    if [ -n "$PODNEST_USER" ]; then
        "$program" --port="$port" --config=/dev/fd/3 --username="$PODNEST_USER" --authenticationDatabase=admin "$@" 3<<END
$config
END
    else
        "$program" --port="$port" "$@"
    fi
}

# The spare database has a mark, so that one of the person with this name is never touched.
spare=podnest_restore
begin="$begin
var spare = db.getSiblingDB('$spare');
var names = spare.getCollectionNames();
if (names.length && names.indexOf('podnest_mark') < 0) {
    print('A database has the name $spare, which Podnest needs for itself. Rename it first.');
    quit(1);
}"
file=${TMPDIR:-/tmp}/podnest-restore

# Old shells print their errors like any other line.
run() {
    out=$(js --eval "$begin $1") || {
        printf '%s\n' "$out" >&2
        exit 1
    }
}

drop() {
    export PODNEST_NAME="$1"
    run "db.getSiblingDB(get('PODNEST_NAME')).dropDatabase();"
}

list() {
    run "admin.adminCommand({ listDatabases: 1, nameOnly: true }).databases
        .map(function (one) { return one.name; })
        .filter(function (name) {
            return ['admin', 'config', 'local', '$spare'].indexOf(name) < 0; })
        .sort().forEach(function (name) {
            if (/[\r\n]/.test(name)) {
                print('The name of a database has more than one line, so it cannot be copied.');
                quit(1);
            }
            print(name);
        });"
}

case $1 in
ready)
    # While the image sets itself up, it answers on 127.0.0.1 only.
    js --host 127.0.0.2 --eval 'db.adminCommand({ ping: 1 })' > /dev/null
    ;;
main)
    printf '%s\n%s\n' "$PODNEST_USER" "$(setting MONGO_INITDB_DATABASE)"
    ;;
look)
    list
    printf '%s\n' "$out"
    ;;
dump)
    tool mongodump --db="$PODNEST_PART" --archive --gzip
    ;;
import)
    copy=$(mktemp "$file.XXXXXX")
    log=$(mktemp "$file.XXXXXX")
    trap 'rm -f "$copy" "$log"' EXIT
    cat > "$copy"
    fail() { printf '%s\n' "$1" >&2; exit 1; }
    if [ "$(od -An -tx1 -N4 "$copy" | tr -d ' ')" != 6de29981 ]; then
        fail 'This is not an archive of MongoDB. Make one with "mongodump --archive --gzip".'
    fi
    load() {
        tool mongorestore --archive="$copy" --stopOnError --nsExclude='admin.*' \
            --nsExclude='config.*' --nsExclude='local.*' "$@" 2> "$log" ||
            fail "$(grep -iE 'fail|error' "$log" | tail -n 3)"
    }
    load
    list
    if [ -z "$out" ]; then fail 'There are no collections in this file.'; fi
    if ! printf '%s\n' "$out" | grep -qxF -e "$PODNEST_PART"; then
        if [ "$(printf '%s\n' "$out" | wc -l)" != 1 ]; then
            fail "The file holds several databases: $(printf '%s' "$out" | tr '\n' ' '). None of them is \
$PODNEST_PART."
        fi
        held=$out
        drop "$held"
        load --nsFrom="$held.\$collection\$" --nsTo="$PODNEST_PART.\$collection\$"
    fi
    ;;
load)
    # Into a spare database first, so that a damaged copy changes nothing. Then again in place of the
    # old data.
    copy=$(mktemp "$file.XXXXXX")
    trap 'rm -f "$copy"' EXIT
    cat > "$copy"
    load() {
        tool mongorestore --archive="$copy" --gzip --stopOnError \
            --nsFrom='$any$.$collection$' --nsTo="$1.\$collection\$"
    }
    drop "$spare"
    run "spare.createCollection('podnest_mark');"
    if ! load "$spare"; then
        drop "$spare"
        exit 1
    fi
    drop "$spare"
    drop "$PODNEST_PART"
    load "$PODNEST_PART"
    ;;
begin)
    # What an interrupted try may have left behind.
    rm -f "$file".*
    ;;
finish | prepare) ;;
check)
    printf '%s\n' "$PODNEST_ABOUT" | while IFS= read -r name; do
        tool mongodump --db="$name" --archive=/dev/null < /dev/null || exit 1
    done
    ;;
esac
