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

# Old versions have another shell, which reads variables in its own way.
if command -v mongosh > /dev/null; then
    js() { HOME=/tmp mongosh --quiet --norc "$@"; }
else
    js() { HOME=/tmp mongo --quiet --norc "$@"; }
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
        "$program" --config=/dev/fd/3 --username="$PODNEST_USER" --authenticationDatabase=admin "$@" 3<<END
$config
END
    else
        "$program" "$@"
    fi
}

drop() {
    PODNEST_NAME=$1 js --eval "$begin db.getSiblingDB(get('PODNEST_NAME')).dropDatabase();" > /dev/null
}

case $1 in
ready)
    # While the image sets itself up, it answers on 127.0.0.1 only.
    js --host 127.0.0.2 --eval 'db.adminCommand({ ping: 1 })' > /dev/null
    ;;
look)
    js --eval "$begin admin.adminCommand({ listDatabases: 1, nameOnly: true }).databases
        .map(function (one) { return one.name; })
        .filter(function (name) {
            return ['admin', 'config', 'local', 'podnest_restore'].indexOf(name) < 0; })
        .sort().forEach(function (name) { print(name); });"
    ;;
dump)
    tool mongodump --db="$PODNEST_PART" --archive --gzip
    ;;
load)
    # Into a spare database first, so that a damaged copy changes nothing. Then again in place of the
    # old data.
    spare=podnest_restore
    copy=$(mktemp)
    trap 'rm -f "$copy"' EXIT
    cat > "$copy"
    load() {
        tool mongorestore --archive="$copy" --gzip --stopOnError \
            --nsFrom='$any$.$collection$' --nsTo="$1.\$collection\$"
    }
    drop "$spare"
    if ! load "$spare"; then
        drop "$spare"
        exit 1
    fi
    drop "$spare"
    drop "$PODNEST_PART"
    load "$PODNEST_PART"
    ;;
begin | finish | prepare) ;;
check)
    printf '%s\n' "$PODNEST_ABOUT" | while IFS= read -r name; do
        tool mongodump --db="$name" --archive=/dev/null < /dev/null || exit 1
    done
    ;;
esac
