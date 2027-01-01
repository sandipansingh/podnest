---
title: Teams, members and roles
description: Work together, and decide who may do what.
sidebar:
  order: 2
---

Projects, servers and API keys belong to a **team**. Only the owner of the install can make teams.

## Invite people

Open **Settings**, then **Teams**, and your team. Choose **Invite someone**, enter their email and
choose a role. Podnest shows an invite link. Send it to them yourself. It works for 7 days.

If an owner has switched on emails to people, in the settings under **Sign-in**, you can tick **Also
send the link by email**. When a link is too old, its invite stays in the list. Choose
**Make a new link** there.

## Roles

| Role | May do |
|---|---|
| **Owner** | Everything |
| **Admin** | See everything, and manage projects, environments, apps, databases, deploys, domains, env vars, volumes, backups, members and invites. Approve plans |
| **Member** | See everything except secret values, deploy, go back to an earlier deploy, and restart apps |

You can also make your own roles under **Roles**, and give a role for the whole team or for one
project. Nobody can hand out more than they have.

## Leaving a team

Removing a person ends their access. Invites they sent stay open, so check the open invites too. If
you do not trust the person, also restart the apps they could open a terminal in.
