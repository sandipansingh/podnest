# Adds or removes one public key of the user that Podnest signs in as. WHO is that user, KEY the
# middle part of the key, which no other key has. To add one, LINE is all of it, and OLD the middle
# part of the key whose limits it gets. It says "there" if the key was there before. Every other line
# stays as it is.
set -eu
umask 077
export KEY LINE OLD

home=$( (getent passwd "$WHO" || grep "^$WHO:" /etc/passwd) 2>/dev/null | head -n 1 | cut -d: -f6)
[ -n "$home" ] || { echo "The user $WHO has no home folder." >&2; exit 64; }
file=$home/.ssh/authorized_keys

# Writes what the awk program says into a copy, and then puts that in the place of the file. So the
# file is never half written, also when the disk is full.
change() {
  real=$(readlink -f "$1")
  new=$real.podnest-new
  rm -f "$new"
  cp -p "$real" "$new"
  awk "$2" "$real" >"$new" || { rm -f "$new"; echo "$real could not be written." >&2; exit 64; }
  restorecon "$new" 2>/dev/null || true
  mv -f "$new" "$real" || { rm -f "$new"; echo "$real could not be replaced." >&2; exit 64; }
}

if [ "$DO" = add ]; then
  if [ ! -e "$file" ]; then
    mkdir -p "$home/.ssh"
    : >>"$file"
    chown "$WHO" "$home/.ssh" "$file"
  fi
  # Some servers also read a second file.
  both() { for one in "$file" "${file}2"; do [ ! -e "$one" ] || { cat "$one"; echo; }; done; }
  if both | awk '!/^[ \t]*#/ && index($0, ENVIRON["KEY"]) { there = 1 } END { exit !there }'; then
    echo there
    exit 0
  fi
  # What the old key may not do, such as sign in from another address, the new one may not either.
  LIMITS=$(both | awk '!found && !/^[ \t]*#/ && (at = index($0, ENVIRON["OLD"])) {
    found = 1; before = substr($0, 1, at - 1)
    sub(/[^ \t]+[ \t]+$/, "", before)
    print before
  }')
  export LIMITS
  change "$file" '
    { print }
    END { print ENVIRON["LIMITS"] ENVIRON["LINE"] }'
else
  for one in "$file" "${file}2"; do
    [ ! -e "$one" ] || change "$one" '
      BEGIN { key = ENVIRON["KEY"] }
      /^[ \t]*#/ || !index($0, key)'
  done
fi
