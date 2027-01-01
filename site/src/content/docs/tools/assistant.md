---
title: AI assistant
description: Ask questions about your Podnest with your own AI provider and key.
---

:::caution
**Experimental:** it was never tried with a real provider or model.
:::

The assistant answers questions such as "Why did my last deploy fail?" inside the dashboard. It is
off until an Owner switches it on for a team.

## Switch it on

Open **Assistant**, and enter:

| Field | What to enter |
|---|---|
| Address | Where your provider takes requests like OpenAI's "chat completions". It often ends with `/v1` |
| Model | Its name, as the provider writes it. It must be able to use tools |
| Key | Saved encrypted and never shown again. If your own model needs none, enter any word |

## A provider that wants more headers

Some gateways in front of a model ask for headers of their own. Open **Settings**, **Connections**,
**New connection**, choose **Other AI provider**, and write them into **More headers**, such as
`cf-access-client-id: abc; cf-access-client-secret: xyz`. They are saved encrypted and never shown
again. Then choose this connection on the page **Assistant**.

## What leaves your server

The provider gets your questions and whatever the assistant reads to answer them, such as logs. It
bills your key. Podnest does not charge and does not save the conversation.

The assistant can do only what you can do, and its risky changes wait for
[approval](/docs/teams/approvals/). It can be wrong, so check what matters. Text in a log or a
repository can try to trick it.

## Your own model

A model on the same server cannot be reached at `127.0.0.1`. Use the server's private address. Private
addresses work only for the first team.
