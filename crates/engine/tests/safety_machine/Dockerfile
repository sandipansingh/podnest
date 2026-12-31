# A stand-in for a whole server: systemd, SSH and a firewall of its own. Needs --privileged.
FROM debian:12
RUN apt-get update -qq \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends systemd systemd-sysv \
      dbus openssh-server nftables iproute2 python3-minimal fail2ban python3-systemd unattended-upgrades >/dev/null \
 && systemctl disable -q fail2ban \
 && ssh-keygen -q -t ed25519 -N '' -f /podnest && ssh-keygen -q -t ed25519 -N '' -f /owner \
 && mkdir -p /root/.ssh && cat /podnest.pub /owner.pub >/root/.ssh/authorized_keys \
 && echo root:secret | chpasswd && echo 'PermitRootLogin yes' >>/etc/ssh/sshd_config \
 && printf '[Service]\nExecStart=/usr/bin/python3 -m http.server 9000\n[Install]\nWantedBy=multi-user.target\n' \
      >/etc/systemd/system/web.service \
 && systemctl enable -q web
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
