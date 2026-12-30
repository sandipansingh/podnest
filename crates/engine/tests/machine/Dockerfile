# A stand-in for a second server: SSH, sudo and the docker command. Its Docker is a socket that the
# test mounts, so it needs no extra rights.
FROM docker:29-cli AS docker

FROM linuxserver/openssh-server:version-10.3_p1-r2
COPY --from=docker /usr/local/bin/docker /usr/local/bin/docker
# "*" instead of "!" means that there is no password, but signing in with a key is allowed.
RUN adduser -D -s /bin/sh deploy \
 && adduser -D -s /bin/sh nosudo \
 && sed -i -E 's/^(root|deploy|nosudo):!?:/\1:*:/' /etc/shadow \
 && echo 'deploy ALL=(ALL) NOPASSWD: ALL' >/etc/sudoers.d/deploy \
 && mkdir -p /root/.ssh /home/deploy/.ssh /home/nosudo/.ssh /run/sshd \
 && ssh-keygen -q -t ed25519 -N '' -f /etc/ssh/host_key \
 && ssh-keygen -q -t ed25519 -N '' -f /client \
 && for home in /root /home/deploy /home/nosudo; do cp /client.pub $home/.ssh/authorized_keys; done \
 && chown -R deploy /home/deploy && chown -R nosudo /home/nosudo && chmod 700 /root /root/.ssh
ENTRYPOINT ["/usr/sbin/sshd.pam", "-D", "-e", "-f", "/dev/null", "-h", "/etc/ssh/host_key"]
CMD ["-o", "PermitRootLogin=prohibit-password"]
