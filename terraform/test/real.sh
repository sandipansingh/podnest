#!/usr/bin/env bash
# Creates, changes, imports and removes resources on a real Podnest server with Terraform,
# OpenTofu and Pulumi, and checks that a second run changes nothing.
#
# Needs go, cargo, curl, jq, python3, terraform and tofu. Pulumi is tested if `pulumi` is found.
# The app part runs only once the server has the routes for apps, and says so when it does not.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
work="$(mktemp -d)"
web=""
trap '[ -z "$web" ] || kill "$web" 2>/dev/null; rm -rf "$work"' EXIT

say() { printf '\n== %s\n' "$*"; }
for tool in go cargo curl jq python3 terraform tofu; do
  command -v "$tool" >/dev/null || { echo "real.sh needs $tool" >&2; exit 1; }
done

say "Build the server and the provider"
(cd "$repo" && cargo build -q -p podnest-server)
(cd "$here/.." && go build -o "$work/bin/terraform-provider-podnest" .)

say "Start a new Podnest"
port="$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')"
mkdir "$work/data"
echo setup-token-of-this-test >"$work/data/setup-token"
PODNEST_DATA_DIR="$work/data" PODNEST_WEB_ADDR="127.0.0.1:$port" PODNEST_ENGINE_SOCKET="$work/engine.sock" \
  "${CARGO_TARGET_DIR:-$repo/target}/debug/podnest-server" web >"$work/web.log" 2>&1 &
web=$!
export PODNEST_ENDPOINT="http://127.0.0.1:$port"
for _ in $(seq 100); do
  curl -s -o /dev/null "$PODNEST_ENDPOINT/api/v1/openapi.json" && break
  sleep 0.1
done
curl -sSf -c "$work/cookies" -H 'content-type: application/json' "$PODNEST_ENDPOINT/api/v1/setup" \
  -d '{"token":"setup-token-of-this-test","email":"test@example.com","name":"Test","password":"a-password-for-this-test"}' >/dev/null
me="$(curl -sSf -b "$work/cookies" "$PODNEST_ENDPOINT/api/v1/me")"
team="$(jq -r '.teams[0].id' <<<"$me")"

# The server cannot make API keys yet, so the test writes one into its database.
PODNEST_TOKEN="pn_$(python3 -c 'import secrets;print(secrets.token_urlsafe(32))')"
export PODNEST_TOKEN
python3 - "$work/data/podnest.db" "$team" "$(jq -r .id <<<"$me")" <<'PY'
import hashlib, os, sqlite3, sys
db = sqlite3.connect(sys.argv[1], timeout=30)
db.execute(
    "INSERT INTO api_keys (id, team_id, user_id, name, token_hash, permissions) VALUES (?, ?, ?, ?, ?, ?)",
    ("key_terraform_test", sys.argv[2], sys.argv[3], "test",
     hashlib.sha256(os.environ["PODNEST_TOKEN"].encode()).hexdigest(), '["*"]'),
)
db.commit()
PY

api() { curl -s -o "$work/answer" -w '%{http_code}' -H "Authorization: Bearer $PODNEST_TOKEN" "$PODNEST_ENDPOINT/api/v1$1"; }
apps=yes
for path in /services /environments; do
  [ "$(api "$path")" != 501 ] || apps=""
done
[ "$apps" ] || echo "NOT TESTED: apps and env vars. This server has not built /services and /environments yet."

# What the server holds must match, not only what the tool says.
project_is() { # project_is <id> <name, or "gone">
  local status
  status="$(api "/projects/$1")"
  if [ "$2" = gone ]; then
    [ "$status" = 404 ] || { echo "project $1 is still there" >&2; exit 1; }
  else
    [ "$(jq -r .name "$work/answer")" = "$2" ] || { echo "project $1 is not named $2" >&2; exit 1; }
  fi
}
setting_is() {
  api /settings >/dev/null
  [ "$(jq -r '.values.name // "gone"' "$work/answer")" = "$1" ] || { echo "the setting name is not $1" >&2; exit 1; }
}

cat >"$work/tfrc" <<TFRC
provider_installation {
  dev_overrides {
    "registry.terraform.io/sandipansingh/podnest" = "$work/bin"
    "registry.opentofu.org/sandipansingh/podnest" = "$work/bin"
  }
  direct {}
}
TFRC
export TF_CLI_CONFIG_FILE="$work/tfrc" CHECKPOINT_DISABLE=1 TF_IN_AUTOMATION=1

for tool in terraform tofu; do
  say "$tool: $("$tool" version | head -1)"
  dir="$work/$tool"
  mkdir "$dir"
  cp "$here/terraform/main.tf" "$dir/"
  [ -z "$apps" ] || cp "$here/terraform/app.tf" "$dir/"
  run() { "$tool" -chdir="$dir" "$@" -no-color >"$work/$tool.log" 2>&1 || { cat "$work/$tool.log" >&2; exit 1; }; }
  vars() { echo -var "team_id=$team" -var "name=$1"; }
  unchanged() {
    # Exit code 0 means no changes, 2 means there are some.
    run plan -detailed-exitcode $(vars "$1")
    echo "$tool: a second run changes nothing"
  }

  run apply -auto-approve $(vars first)
  id="$("$tool" -chdir="$dir" show -json | jq -r '.values.root_module.resources[] | select(.address=="podnest_project.test").values.id')"
  project_is "$id" first
  setting_is first
  echo "$tool: created"
  unchanged first

  run apply -auto-approve $(vars second)
  project_is "$id" second
  setting_is second
  ! grep -q "not-a-real-secret" "$work/$tool.log" || { echo "$tool printed a secret" >&2; exit 1; }
  echo "$tool: changed"
  unchanged second

  run state rm podnest_project.test podnest_setting.name
  run import $(vars second) podnest_project.test "$id"
  run import $(vars second) podnest_setting.name name
  echo "$tool: imported"
  unchanged second

  if [ "$apps" ]; then
    app="$("$tool" -chdir="$dir" show -json | jq -r '.values.root_module.resources[] | select(.address=="podnest_app.test").values.id')"
    var="$("$tool" -chdir="$dir" show -json | jq -r '.values.root_module.resources[] | select(.address=="podnest_env_var.test").values.id')"
    run state rm podnest_app.test podnest_env_var.test
    run import $(vars second) podnest_app.test "$app"
    run import $(vars second) podnest_env_var.test "$app/$var"
    # Podnest never gives a secret back, so the first run after an import writes it again.
    run apply -auto-approve $(vars second)
    echo "$tool: app and env var imported"
    unchanged second
  fi

  run destroy -auto-approve $(vars second)
  project_is "$id" gone
  setting_is gone
  echo "$tool: removed"
done

if ! command -v pulumi >/dev/null; then
  say "NOT TESTED: Pulumi, because there is no pulumi here"
  exit 0
fi
say "pulumi $(pulumi version 2>/dev/null | head -1)"
export PULUMI_HOME="${PULUMI_HOME:-$work/pulumi-home}" PULUMI_BACKEND_URL="file://$work/pulumi-state" \
  PULUMI_CONFIG_PASSPHRASE=only-for-this-test PULUMI_SKIP_UPDATE_CHECK=true
mkdir "$work/pulumi-state" "$work/pulumi"
cp "$here/pulumi/Pulumi.yaml" "$work/pulumi/"
[ -z "$apps" ] || cat "$here/pulumi/app.yaml" >>"$work/pulumi/Pulumi.yaml"
cd "$work/pulumi"
run() { "$@" --non-interactive >"$work/pulumi.log" 2>&1 || { cat "$work/pulumi.log" >&2; exit 1; }; }
# The same provider, through Pulumi's bridge for Terraform providers.
pulumi package add terraform-provider "$work/bin/terraform-provider-podnest" >"$work/pulumi.log" 2>&1 ||
  { cat "$work/pulumi.log" >&2; exit 1; }
run pulumi stack init test
run pulumi config set teamId "$team"
run pulumi config set name third
unchanged() {
  run pulumi preview --refresh --expect-no-changes
  echo "pulumi: a second run changes nothing"
}
resource() { pulumi stack export | jq -r --arg name "$1" --arg part "$2" '.deployment.resources[] | select(.urn | endswith("::" + $name))[$part]'; }

run pulumi up --yes --skip-preview
id="$(resource test id)"
project_is "$id" third
setting_is third
echo "pulumi: created"
unchanged

run pulumi config set name fourth
run pulumi up --yes --skip-preview
project_is "$id" fourth
setting_is fourth
! pulumi stack export | grep -q "not-a-real-secret" || { echo "pulumi saved a secret in plain text" >&2; exit 1; }
echo "pulumi: changed"
unchanged

# Projects and settings have nothing that depends on them once the app is gone.
if [ -z "$apps" ]; then
  run pulumi state delete "$(resource test urn)" --yes
  run pulumi import podnest:index/project:Project test "$id" --yes --protect=false --generate-code=false
  run pulumi state delete "$(resource setting urn)" --yes
  run pulumi import podnest:index/setting:Setting setting name --yes --protect=false --generate-code=false
  echo "pulumi: imported"
  unchanged
else
  app="$(resource web id)"
  var="$(resource apiKey id)"
  run pulumi state delete "$(resource apiKey urn)" --yes
  run pulumi state delete "$(resource web urn)" --yes
  run pulumi import podnest:index/app:App web "$app" --yes --protect=false --generate-code=false
  run pulumi import podnest:index/envVar:EnvVar apiKey "$app/$var" --yes --protect=false --generate-code=false
  run pulumi up --yes --skip-preview
  echo "pulumi: app and env var imported"
  unchanged
fi

run pulumi destroy --yes --skip-preview
project_is "$id" gone
setting_is gone
echo "pulumi: removed"

say "All passed"
