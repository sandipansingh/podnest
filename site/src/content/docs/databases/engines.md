---
title: Kinds of database
description: The databases Podnest can run, their versions, ports and limits.
---

The first version in each row is the one Podnest recommends.

| Kind | Versions | Port for apps | TLS from outside |
|---|---|---|---|
| PostgreSQL | 18, 19, 17, 16, 15 | 5432 | Required when on |
| MySQL | 9.7, 8.4, 26.10 | 3306 | Offered |
| MariaDB | 12.3, 11.8, 11.4, 10.11 | 3306 | Offered |
| MongoDB | 8.0, 8.3, 7.0 | 27017 | Offered |
| Redis | 8, 7.4, 7.2 | 6379 | Required when on |
| Valkey | 9, 8.1, 8.0, 7.2 | 6379 | Required when on |
| KeyDB | latest | 6379 | Required when on |
| Dragonfly | v2.2.1, v1.40.0 | 6379 | Not possible |
| ClickHouse | 26.8, 26.3, 25.8 | 8123 (HTTP) | Required when on |
| libSQL | v0.24.33, v0.24.32 | 8080 (HTTP) | Not possible |
| [SQLite](/docs/databases/sqlite/) | 3 | A file, no port | Not possible |

**Offered** means that encrypted connections work, and plain ones are still let in. See
[access from the internet](/docs/databases/access/).

## Things to know

- **ClickHouse** is reached over HTTP. With TLS, HTTPS also answers on port 8443 and the native
  protocol on port 9440.
- **MongoDB** runs as one server. A backup reads one collection after the other, so writes during a
  backup can leave collections out of step with each other.
- **MongoDB with transactions and change streams** is a choice under **More choices** of a new
  database. Prisma needs it, for example. MongoDB is then a replica set of one server, and the
  address ends with `replicaSet=podnest&directConnection=true`. Keep both, also from outside. Its log
  takes up to 1 GB of the disk. For a database that is there already, add the line
  `replication.replSetName = podnest` under **Settings of MongoDB**. This changes the address, and so
  does taking the line away. Apps that still run with the old address can't connect, so deploy each
  app that uses it again right after. Before you go back to an older Podnest that does not have this
  choice, take the line away, or this MongoDB does not start.
- **libSQL** uses a token in place of a password. Restoring it needs memory of about twice the size
  of the copy.
