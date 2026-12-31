---
title: AI apps (MCP)
description: Let an AI app work with your Podnest, with a person approving risky changes.
---

`podnest mcp` lets an AI app that supports MCP read and change things in Podnest. The AI app starts
the program on your computer.

1. Open **AI tools** in the dashboard. An AI app needs the dashboard at its `https` address.
2. Get the [`podnest` program](/docs/tools/cli/) on the computer where the AI app runs.
3. Make an API key and tick **An AI uses this key**. Other keys are refused. Choose only what the AI
   needs.
4. Copy the settings from **AI tools** into the AI app, and put your key in them.

Then ask it something, such as "Which projects are on Podnest?"

## What an AI may do

A risky change waits until a person [approves it](/docs/teams/approvals/). The first team can allow
some actions without asking. What is deleted stays in the bin for 7 days.

:::caution
Text in a log or a repository can try to trick an AI. Keep the approvals on for anything you cannot
get back.
:::
