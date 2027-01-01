#!/usr/bin/env bash
# Tests the installer's checks, questions and Docker setup on clean Ubuntu 22.04, 24.04 and 26.04, and
# Debian 12 and 13, in ordinary containers. Those cannot run Docker themselves, so starting Podnest is
# tested by on-server.sh instead.
#
#   install/tests/clean-system.sh [ubuntu:22.04|ubuntu:24.04|ubuntu:26.04|debian:12|debian:13]
#
# DEBIAN_IMAGE replaces debian:12, for a machine that cannot reach deb.debian.org.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
install=$(dirname "$here")

if [ "${1:-}" != inside ] && [ "${1:-}" != port ]; then
  if [ $# = 0 ]; then
    work=$(mktemp -d) codes=0
    systems="ubuntu:22.04 ubuntu:24.04 ubuntu:26.04 debian:12 debian:13"
    for s in $systems; do ("$0" "$s" >"$work/$s" 2>&1; echo $? >"$work/$s.code") & done
    wait
    for s in $systems; do cat "$work/$s"; codes=$((codes + $(cat "$work/$s.code"))); done
    rm -rf "$work"
    exit $((codes > 0))
  fi
  image=$1
  [ "$image" != debian:12 ] || image=${DEBIAN_IMAGE:-debian:12}
  echo "== $1 (image $image)"
  small=$(mktemp) options=(--network host)
  printf 'MemTotal:        1990000 kB\n' >"$small"
  if [ -n "${HTTPS_PROXY:-}" ]; then # a machine behind a proxy
    options+=(-e "https_proxy=$HTTPS_PROXY" -e CURL_CA_BUNDLE=/proxy-ca.crt -v "${SSL_CERT_FILE:-/etc/ssl/certs/ca-certificates.crt}:/proxy-ca.crt:ro")
  fi
  docker run --rm --entrypoint bash "${options[@]}" -v "$install:/install:ro" -v "$small:/small:ro" -v "$small:/proc/meminfo:ro" "$image" \
    /install/tests/clean-system.sh inside "$1"
  code=$?
  # On its own network, because the other systems share one and would find this port busy too.
  docker run --rm --network none --entrypoint bash -v "$install:/install:ro" "$image" /install/tests/clean-system.sh port "$1" || code=1
  rm -f "$small"
  exit $code
fi

# --- Inside the container --------------------------------------------------------------------

system=$2 passed=0 failed=0 out=/tmp/out
good=(--domain deploy.example.com --apps-domain apps.example.com --server-ip 192.0.2.10 --yes)
check() {
  local what=$1; shift
  if "$@" >/tmp/check 2>&1; then passed=$((passed + 1)); echo "  ok    $what"
  else failed=$((failed + 1)); echo "  FAIL  $what"; tail -8 /tmp/check | sed 's/^/          /'; fi
}
run() { bash /install/install.sh "$@" >$out 2>&1 </dev/null; }
said() { grep -qE -- "$1" $out || { cat $out; return 1; }; }
refuses() { # words, options...
  local words=$1; shift
  ! run "$@" && said "$words" && [ ! -e /opt/podnest ] && [ ! -e /var/lib/podnest ]
}

if [ "$1" = port ]; then
  perl -MIO::Socket::INET -e '$s = IO::Socket::INET->new(LocalAddr => "0.0.0.0", LocalPort => 80, Listen => 1) or die; sleep 60' &
  sleep 1
  check "refuses when port 80 is taken" refuses "Port 80 is already used" "${good[@]}"
  kill %%
  [ "$failed" = 0 ]
  exit
fi

if [ -n "${https_proxy:-}" ]; then
  sed -i 's|http://|https://|' /etc/apt/sources.list /etc/apt/sources.list.d/* 2>/dev/null
  echo 'Acquire::https::CAInfo "/proxy-ca.crt";' >/etc/apt/apt.conf.d/99proxy
fi

echo "- a clean system"
check "has no Docker yet" test -z "$(command -v docker)"
cp /etc/os-release /tmp/os-release
sed -i 's/^VERSION_ID=.*/VERSION_ID="9.9"/' /etc/os-release
check "refuses another version of the system" refuses "9.9. Podnest supports" "${good[@]}"
cat /tmp/os-release >/etc/os-release
check "needs both domains or none" refuses "valid --apps-domain" --domain deploy.example.com --yes
check "needs a real domain" refuses '"localhost" is not a domain' --domain localhost --apps-domain apps.example.com --yes
check "does not let a domain carry other text" refuses "is not a domain" --domain 'a.com|x' --apps-domain apps.example.com --yes
check "needs two different domains" refuses "different domains" --domain example.com --apps-domain example.com --yes
check "keeps the dashboard out of the apps domain" refuses "cannot be under" --domain deploy.apps.example.com --apps-domain apps.example.com --yes
check "refuses an unknown option" refuses "Unknown option: --what" --what
check "refuses an unknown database" refuses "sqlite or postgres" "${good[@]}" --database oracle
stops_half_way() { # wherever the download ends before the last bracket
  local size cut shell
  size=$(stat -c %s /install/install.sh)
  for cut in $(seq 19 45) 2000 9000 $((size - 1200)); do
    head -c $((size - cut)) /install/install.sh >/tmp/half.sh
    for shell in sh bash; do
      "$shell" /tmp/half.sh --yes >/tmp/half.out 2>/dev/null </dev/null
      [ ! -s /tmp/half.out ] && [ ! -e /opt/podnest ] || { echo "$cut bytes missing, $shell:"; cat /tmp/half.out; return 1; }
    done
  done
}
check "a download that stops half way does nothing" stops_half_way
check "runs with sh too, as people type it" bash -c 'cat /install/install.sh | sh -s -- --help | grep "^Usage: install.sh"'
if command -v setpriv >/dev/null; then
  check "needs root" bash -c 'setpriv --reuid 65534 bash /install/install.sh 2>&1 | grep "as root" >/dev/null'
fi

echo "- installing Docker"
run "${good[@]}"
check "stops because Docker cannot run in here" said "Docker is installed but not running"
check "installed Docker from Docker's own source" bash -c 'dpkg -s docker-ce docker-compose-plugin containerd.io >/dev/null && grep -r "download.docker.com/linux/'"${system%%:*}"' " /etc/apt/sources.list.d'
check "with Compose" docker compose version
check "warns when swap is not possible" said "does not allow swap"
check "and leaves no swap file" test ! -e /swapfile.podnest
check "nor a line for it" bash -c '! grep swapfile.podnest /etc/fstab'

echo "- questions and later checks, with a Docker that only pretends"
mv /usr/bin/docker /usr/bin/docker.real
pretend() { # server version, does compose work
  printf '#!/bin/bash\ncase "$1" in version) echo %s ;; compose) exit %s ;; inspect | pull) exit 1 ;; esac\n' "$1" "$2" >/usr/bin/docker
  chmod +x /usr/bin/docker
}
pretend 27.5.1 0
check "refuses an old Docker" refuses "27.5.1 is too old" "${good[@]}"
pretend 29.1.0 1
check "refuses a Docker without Compose" refuses "no Compose plugin" "${good[@]}"
pretend 29.1.0 0
# As people type it: no terminal, no options, no domain.
free() { ! (cat /install/install.sh | sh -s -- --server-ip 192.0.2.10) >$out 2>&1 && ! grep -q "Add these DNS" $out && said "Could not download"; }
check "asks nothing without domains" free
check "says when the download fails" refuses "Could not download ghcr.io/sandipansingh/podnest:latest" "${good[@]}"
check "takes --no-dashboard" refuses "Could not download" "${good[@]}" --no-dashboard
mkdir -p /snap/bin && mv /usr/bin/docker /snap/bin/docker && ln -s /snap/bin/docker /usr/bin/docker
check "refuses Docker from snap" refuses "installed with snap" "${good[@]}"
rm /usr/bin/docker; pretend 29.1.0 0
if command -v script >/dev/null; then
  # As people run it: the script comes in on standard input, the answers from the terminal.
  (sleep 2; echo "https://Deploy.Example.com/"; sleep 1; echo "*.apps.example.com"; sleep 2; echo skip; sleep 2) |
    script -qec "bash -c 'cat /install/install.sh | sh -s -- --server-ip 192.0.2.10 --domain not_a_domain'" /dev/null >$out 2>&1
  check "asks again after a wrong answer" said '"not_a_domain" is not a domain name'
  check "tidies the answers and shows the records" said 'A +deploy\.example\.com +192\.0\.2\.10'
  check "for the apps too" said 'A +\*\.apps\.example\.com +192\.0\.2\.10'
  check "takes skip for an answer" said "Downloading Podnest"
fi
echo "$system: $passed passed, $failed failed"
[ "$failed" = 0 ]
