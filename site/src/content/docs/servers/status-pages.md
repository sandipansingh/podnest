---
title: Status pages
description: A public page that shows your visitors which apps work.
sidebar:
  order: 5
---

A status page shows your customers the apps that you choose, under names that you type, with 30 days
of uptime and your notes. It is off until you make it public.

**Experimental**, from version 0.1.5-preview.4.

## Make one

1. Switch on **Site checks and usage**: **Servers**, then **Alerts**, under **What is checked**.
2. Open **Settings**, then **Status pages**, and choose **New status page**.
3. Choose **Add an app** for each app to show, and give it a name that your visitors understand.
4. Choose **Make it public**. Podnest first shows what visitors will see.

The page's address is made from its name and a random part, and does not change later. Everyone who
has the address can open it.

## Notes

Choose **Write a note** to tell visitors what goes on: **A problem**, **Planned work** or
**Something else**. Mark it **It is over** when it is done. Visitors see the 30 newest notes.

## A badge for your README

While the page is public, it has a small picture that says **up**, **partly down**, **down** and so
on. Open the page in **Settings**, then **Status pages**, and copy the Markdown under **Badge**. The
picture needs no sign-in, and goes away when you switch the page off.

## Good to know

- An app that goes down shows within about two minutes.
- Without the checks, the page says **Not measured**. That is also so for apps without a public
  address, which are not checked.
- A team can have 20 pages, and a page 50 apps and 200 notes.
- A status page cannot have a domain of its own yet.
