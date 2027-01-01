# A server for tests: Docker, SSH and iptables in one privileged container, so that a Docker Swarm
# of several servers fits on one computer.
FROM docker:29-dind
# A network that opens everything has a certificate of its own.
RUN --mount=type=secret,id=ca,target=/etc/ssl/certs/ca-certificates.crt \
    apk add --no-cache openssh-server \
 && ssh-keygen -A \
 && mkdir -p /root/.ssh /run/sshd \
 && ssh-keygen -q -t ed25519 -N '' -f /client \
 && cp /client.pub /root/.ssh/authorized_keys \
 && chmod 700 /root/.ssh \
 && sed -i -E 's/^root:!?:/root:*:/' /etc/shadow
# The one of this small system cannot wait for some seconds only, as the one of Ubuntu and Debian can.
RUN printf '#!/bin/sh\n[ "$1" != -w ] || shift 2\nexec /bin/busybox flock "$@"\n' > /usr/local/bin/flock \
  && chmod +x /usr/local/bin/flock
