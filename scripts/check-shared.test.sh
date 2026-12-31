#!/usr/bin/env bash
# Tests for check-shared.sh.
set -uo pipefail
cd "$(dirname "$0")"
failed=0

expect() { # expect <pass|fail> <title> <file>
  local got=pass
  echo "$3" | SHARED='' ./check-shared.sh "$2" >/dev/null 2>&1 || got=fail
  if [ "$got" != "$1" ]; then echo "check-shared: '$3' with title '$2': expected $1, got $got" >&2; failed=1; fi
}

expect fail "[login] add passkeys" crates/core/src/error.rs
expect fail "[login] add passkeys" crates/actions/src/run.rs
expect fail "[login] add passkeys" crates/api/src/guard.rs
expect fail "[dns] add Porkbun" crates/integrations/src/dns/mod.rs
expect fail "[docs] tidy" CLAUDE.md
expect fail "[docs] tidy" .github/workflows/check.yml
expect fail "not [shared]" crates/db/src/lib.rs
expect pass "[shared] add a column" crates/db/src/lib.rs
expect pass "[projects] rename" crates/actions/src/areas/projects/mod.rs
expect pass "[projects] rename" crates/api/src/routes/projects/mod.rs
expect pass "[dns] add Porkbun" crates/integrations/src/dns/porkbun.rs
expect pass "[site] new page" site/index.html

# On a pull request that is not a batch, it is only a note that names the files.
note=$(echo crates/db/src/lib.rs | SHARED=note ./check-shared.sh "[login] add passkeys") || failed=1
if [[ "$note" != "::warning "*crates/db/src/lib.rs ]]; then echo "check-shared: no note: $note" >&2; failed=1; fi

[ $failed -eq 0 ] && echo "check-shared: ok"
exit $failed
