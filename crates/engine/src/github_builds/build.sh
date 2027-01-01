# Builds one deploy on GitHub's machine and sends the image to Podnest. The lines above it hold the
# app's settings, and `web` puts the env vars before them.
set -euo pipefail

# Whoever may start the workflow by hand can name another commit, which nobody let into this branch.
# The build that Podnest started still goes on, so Podnest is not told about this one.
if [ "$(git rev-parse HEAD)" != "$commit" ]; then
  echo "This is not the commit that Podnest deploys, so it is not built." >&2
  exit 1
fi

work="$(mktemp -d)"
builder="podnest-$$"

# GitHub's tokens last only minutes, so each call gets a new one.
send() {
  local at="$1" token
  shift
  # The tokens are not on the command line, where other programs could see them.
  token="$(curl -fsS -H @- "$ACTIONS_ID_TOKEN_REQUEST_URL&audience=$PODNEST" \
    <<<"authorization: bearer $ACTIONS_ID_TOKEN_REQUEST_TOKEN" | jq -r .value)"
  curl -fsS -X POST -H @- "$@" "$PODNEST$at" <<<"authorization: bearer $token" >/dev/null
}

finish() {
  local code=$?
  if [ "$code" != 0 ]; then
    echo "The build failed. Podnest keeps the old version."
    send /failed || true
  fi
  docker buildx rm -f "$builder" >/dev/null 2>&1 || true
  rm -rf "$work"
  exit "$code"
}
trap finish EXIT

# What the build may know about its deploy, given like the env vars and also as arguments.
arguments=()
for fact in "${facts[@]}"; do
  name="${fact%%=*}"
  export "$fact"
  secrets+=(--secret "id=$name,env=$name")
  names+=("--env=$name")
  values+=(-e "$fact")
  arguments+=(--build-arg "$fact")
done

# The env vars that the Dockerfile names in an `ARG`. Secret ones are not given, because arguments stay
# in the history of the image.
take_arguments() {
  local entry name lines
  lines="$(sed '/^[[:space:]]*#/d' "$1" | sed -E ':a;/\\[[:space:]]*$/{N;s/\\[[:space:]]*\n/ /;ba}' |
    grep -Ei '^[[:space:]]*ARG[[:space:]]' || true)"
  for entry in "${values[@]}"; do
    name="${entry%%=*}"
    if [[ "$entry" == -e || "${name^^}" == BUILDKIT_* || " ${facts[*]%%=*} " == *" $name "* ]] ||
      ! grep -Eq "[[:space:]]$name([[:space:]=]|$)" <<<"$lines"; then
      continue
    fi
    if [[ " ${open[*]} " == *" $name "* ]]; then
      arguments+=(--build-arg "$entry")
    elif ! grep -Fq "id=$name" "$1"; then
      echo "The Dockerfile has \"ARG $name\", but $name is a secret, so it gets no value there. Mark it" \
        "as not secret, or read it in a step with RUN --mount=type=secret,id=$name,env=$name"
    fi
  done
}

with_dockerfile() {
  take_arguments "$1"
  build "${@:2}" -f "$1" .
}

build() {
  docker buildx build --builder "$builder" --progress plain --provenance=false --sbom=false \
    --output "type=docker,name=$image,compression=uncompressed,dest=$work/image.tar" \
    "${secrets[@]}" "${arguments[@]}" "$@"
}

with_railpack() {
  mkdir "$work/plan"
  # Without its rights, not even root could write into a folder of GitHub's user.
  docker run --rm --user "$(id -u):$(id -g)" --cap-drop ALL \
    --security-opt no-new-privileges --entrypoint /railpack \
    -v "$PWD:/app:ro" -v "$work/plan:/plan" "${values[@]}" "$railpack" \
    prepare /app --plan-out=/plan/railpack-plan.json "${names[@]}"
  build --build-arg "BUILDKIT_SYNTAX=$railpack" -f "$work/plan/railpack-plan.json" .
}

with_files() {
  mkdir "$work/extra"
  printf %s "$static_dockerfile" >"$work/extra/Dockerfile"
  printf '.git\n.env*\n' >"$work/extra/Dockerfile.dockerignore"
  printf %s "$static_caddyfile" >"$work/extra/Caddyfile"
  build --build-context "extra=$work/extra" -f "$work/extra/Dockerfile" "./$path"
}

if [ -e .gitmodules ]; then
  git submodule update -q --init --recursive --depth=1
fi
if [ -n "$patch" ]; then
  printf '%s\n' "$patch" | git apply --whitespace=nowarn -
fi
cd "./$root"
docker buildx create --name "$builder" --driver docker-container \
  --driver-opt "image=$buildkit" >/dev/null

case "$method" in
  dockerfile) with_dockerfile "./$path" ${stage:+--target "$stage"} ;;
  static) with_files ;;
  railpack) with_railpack ;;
  auto) if [ -e Dockerfile ]; then with_dockerfile Dockerfile; else with_railpack; fi ;;
esac

echo "Sending the image to Podnest"
gzip -1 "$work/image.tar"
send "" -T "$work/image.tar.gz" --speed-limit 1000 --speed-time 60
echo "Podnest has the image and starts it now"
