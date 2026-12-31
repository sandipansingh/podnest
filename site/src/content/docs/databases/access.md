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

## TLS

What TLS does depends on the [kind of database](/docs/databases/engines/).

- **PostgreSQL, Redis, Valkey, KeyDB and ClickHouse** accept only encrypted connections from outside.
- **MySQL, MariaDB and MongoDB** offer TLS, but also let in programs that do not use it.
  Switch TLS on in every program that connects from outside.
- **Dragonfly and libSQL** cannot encrypt here. Others on the way can read the password and all
  data.

You can download the database's certificate on the same tab, so that a program can check that it
talks to this database. In PostgreSQL that is `sslmode=verify-ca` with `sslrootcert`.

Apps in the same environment can always connect without TLS.

## Change the password

On the **Connect** tab choose **Change password**. Type 8 to 128 characters, or leave it empty to get
a strong one, which you see once.

The database restarts. Apps with the old password cannot connect until you give them the new one.
Podnest never shows a saved password again. If you lost it, make a new one.
