#!/usr/bin/env bash
# Plays whole servers, with systemd and a Docker of their own, and runs on-server.sh on them: a clean
# system, the install, updates, a restart of the server in the middle of an update, and the uninstall.
#
#   PODNEST_THROWAWAY=yes install/tests/played-server.sh [ubuntu:22.04|ubuntu:24.04|ubuntu:26.04|debian:12|debian:13] [part of on-server.sh]
#
# Without a part it runs all of them and a restart. The servers are containers with full rights on THIS
# machine (docker run --privileged), so run it only on a machine you can throw away, never in GitHub's checks.
#
# DEBIAN_IMAGE replaces debian:12, for a machine that cannot reach deb.debian.org. It needs systemd in it.
# Behind a proxy, PLAYED_PROXY is its address as the servers see it, and SSL_CERT_FILE its certificate.
set -uo pipefail
[ "${PODNEST_THROWAWAY:-}" = yes ] || { echo "Set PODNEST_THROWAWAY=yes on a machine you can throw away."; exit 2; }
root=$(cd "$(dirname "$0")/../.." && pwd)
systems="ubuntu:22.04 ubuntu:24.04 ubuntu:26.04 debian:12 debian:13"
case ${1:-} in "") ;; ubuntu:22.04 | ubuntu:24.04 | ubuntu:26.04 | debian:12 | debian:13) systems=$1 ;; *) echo "Unknown: $1"; exit 2 ;; esac
part=${2:-}
failed=0

inside() { docker exec -e PODNEST_THROWAWAY=yes ${proxy[@]+"${proxy[@]}"} "$name" "$@"; }

up() { # waits until systemd has started everything
  for _ in $(seq 60); do
    case $(docker exec "$name" systemctl is-system-running 2>/dev/null) in running | degraded) return 0 ;; esac
    sleep 1
  done
  echo "The played server did not start."; docker logs --tail 20 "$name"; return 1
}

make_server() { # system
  local image=$1 work code cgroups=()
  # Its systemd needs the newer kind of control groups, which an older machine keeps beside the old one.
  if [ "$1" = ubuntu:26.04 ] && [ -d /sys/fs/cgroup/unified ]; then cgroups=(-v /sys/fs/cgroup/unified:/sys/fs/cgroup:rw); fi
  [ "$image" != debian:12 ] || image=${DEBIAN_IMAGE:-debian:12}
  work=$(mktemp -d)
  cp "${SSL_CERT_FILE:-/etc/ssl/certs/ca-certificates.crt}" "$work/ca.crt"
  cat >"$work/Dockerfile" <<'T'
ARG FROM
FROM $FROM
ARG PROXY
COPY ca.crt /usr/local/share/played-ca.crt
RUN if [ -n "$PROXY" ]; then \
      sed -i 's|http://|https://|' /etc/apt/sources.list /etc/apt/sources.list.d/* 2>/dev/null; \
      printf 'Acquire::https::Proxy "%s";\nAcquire::https::CAInfo "/usr/local/share/played-ca.crt";\n' "$PROXY" >/etc/apt/apt.conf.d/99proxy; \
      mkdir -p /etc/systemd/system/docker.service.d; \
      printf '[Service]\nEnvironment=HTTPS_PROXY=%s NO_PROXY=127.0.0.1,localhost SSL_CERT_FILE=/usr/local/share/played-ca.crt\n' "$PROXY" >/etc/systemd/system/docker.service.d/proxy.conf; \
    fi; \
    command -v systemctl >/dev/null && command -v curl >/dev/null || { apt-get update -q && \
      DEBIAN_FRONTEND=noninteractive apt-get install -yq --no-install-recommends systemd systemd-sysv dbus ca-certificates curl iproute2 kmod procps; }
STOPSIGNAL SIGRTMIN+3
ENTRYPOINT []
CMD ["/sbin/init"]
T
  docker build -q --build-arg FROM="$image" --build-arg PROXY="${PLAYED_PROXY:-}" -t "$name" "$work" >"$work/out" 2>&1 || cat "$work/out"
  rm -rf "$work"
  docker run -d --name "$name" --hostname "$name" --privileged --network podnest-played --tmpfs /run --tmpfs /run/lock \
    ${cgroups[@]+"${cgroups[@]}"} -v /var/lib/docker -v /var/lib/containerd -v "$root:/podnest:ro" "$name" >/dev/null && up
}

play() { # system
  local code=0
  echo; echo "== a played server: $1"
  make_server "$1" || return 1
  if [ "$part" != restart ]; then inside /podnest/install/tests/on-server.sh ${part:+"$part"} || code=1; fi
  case $part in
    "" | restart)
      inside /podnest/install/tests/on-server.sh before-restart || code=1
      docker restart -t 90 "$name" >/dev/null && up && inside /podnest/install/tests/on-server.sh after-restart || code=1
      ;;
  esac
  return $code
}

proxy=()
[ -z "${PLAYED_PROXY:-}" ] || proxy=(-e "https_proxy=$PLAYED_PROXY" -e CURL_CA_BUNDLE=/usr/local/share/played-ca.crt)
for system in $systems; do
  name=podnest-played-${system/:/-}
  docker rm -f -v "$name" >/dev/null 2>&1
  play "$system" || failed=1
  [ -n "${KEEP:-}" ] || { docker rm -f -v "$name"; docker rmi -f "$name"; } >/dev/null 2>&1
done
exit $failed
