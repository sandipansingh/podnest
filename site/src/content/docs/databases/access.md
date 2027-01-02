---
title: Database access and passwords
description: Open a database to the internet, use TLS, and change the password.
---

A database is closed to the internet. Apps on Podnest do not need it to be open. Open it only for a
program that runs somewhere else.

## Open it

1. Open the database and the **Internet access** tab.
2. Choose **Open to the internet**.
3. Leave the **port** empty to get a free one, or pick one from 1024 to 65535.
4. Leave **Encrypt connections (TLS)** on where it is offered.

The database restarts, so apps lose it for a moment. Anyone in the world can then try passwords on
it, so use a long one. **Close it** shuts the port again.

## Let only some addresses in

Under **Only these addresses**, write the IP addresses or ranges that may connect, one on each line,
such as `203.0.113.7` or `2001:db8::/32`. Everybody else gets no answer. Empty lets everybody in.

- Only an **Owner** of the first team can set or change the list, because it changes the firewall of
  the server. To let others do it, give them a role of your own with **Servers: choose which addresses
  reach databases**. In the API it is `servers.database_addresses`, and `servers.*` is not enough.
- Everybody who can change the database can still close it. Opening it again with a list,
  or moving it to another server while it is open with one, needs the permission.
- You can change the list later with **Change addresses**. The database does not restart.
- If the list has only IPv4 addresses, nobody gets in over IPv6.
- Programs on the server itself always get in. Apps on Podnest use the address inside, so the list is
  not about them.
- The server needs `nftables`. Podnest installs it on Debian and Ubuntu. If the rules cannot be set,
  the database does not open. One that is **already open** stays open to everybody until its first
  list is in place.
- After a restart of the server, the rules are there before Docker starts. If they can't be loaded then,
  the port can be open to everybody until Podnest has started and sets them again.
- If you load the server's own nftables rules again and they begin with `flush ruleset`, as in
  `/etc/nftables.conf`, the lists are gone too. Podnest sets them again within 15 minutes. Restart
  `podnest-databases.service` to have them back at once.

## TLS

What TLS does depends on the [kind of database](/docs/databases/engines/).

- **PostgreSQL, Redis, Valkey, KeyDB and ClickHouse** accept only encrypted connections from outside.
- **MySQL, MariaDB and MongoDB** offer TLS, but also let in programs that do not use it.
  Switch TLS on in every program that connects from outside.
- **Dragonfly and libSQL** cannot encrypt here. Others on the way can read the password and all
  data.

You can download the database's certificate on the same tab, so that a program can check that it
talks to this database:

| Program | Settings |
|---|---|
| PostgreSQL | `sslmode=verify-full` and `sslrootcert` with the file |
| MySQL | `ssl-mode=VERIFY_IDENTITY` and `ssl-ca` with the file |
| MongoDB | `tls=true` and `tlsCAFile` with the file |

The certificate is good for the address that Podnest shows. If your programs use another one, such as
a domain of your own, choose **New certificate** and type it. Do the same if the server gets another
address. Programs that check the old certificate need the new one.

A database that was opened with an older version of Podnest keeps its certificate, which does not name
the address. Use `sslmode=verify-ca` or `ssl-mode=VERIFY_CA` with it, or make a new one.

Apps in the same environment can always connect without TLS.

## Change the password

On the **Connect** tab choose **Change password**. Type 8 to 128 characters, or leave it empty to get
a strong one, which you see once.

The database restarts. Apps with the old password cannot connect until you give them the new one.
Podnest never shows a saved password again. If you lost it, make a new one.
