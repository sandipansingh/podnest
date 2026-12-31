# A stand-in for a second server: SSH, sudo, iptables and the docker command. Its Docker is a socket
# that the test mounts. The firewall that it sets is its own, not the one of this computer.
FROM docker:29-dind AS docker

FROM linuxserver/openssh-server:version-10.3_p1-r2
COPY --from=docker /usr/local/bin/docker /usr/local/bin/docker
COPY --from=docker /usr/sbin/*tables* /usr/sbin/
COPY --from=docker /usr/lib/libxtables* /usr/lib/libmnl* /usr/lib/libnftnl* /usr/lib/
COPY --from=docker /usr/lib/xtables /usr/lib/xtables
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
