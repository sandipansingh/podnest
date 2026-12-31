# A server for tests: Docker, SSH and iptables in one privileged container, so that a Docker Swarm
# of several servers fits on one computer.
FROM docker:29-dind
RUN apk add --no-cache openssh-server \
 && ssh-keygen -A \
 && mkdir -p /root/.ssh /run/sshd \
 && ssh-keygen -q -t ed25519 -N '' -f /client \
 && cp /client.pub /root/.ssh/authorized_keys \
 && chmod 700 /root/.ssh \
 && sed -i -E 's/^root:!?:/root:*:/' /etc/shadow
