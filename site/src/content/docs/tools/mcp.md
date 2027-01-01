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

## AI apps that run elsewhere

ChatGPT, claude.ai and other apps in the browser cannot start a program. They take an address instead.
It is off at first.

1. An Owner of the first team opens **AI tools** and switches on **Address for AI apps**.
2. Add the address in the AI app as an MCP server or connector, such as
   `https://podnest.example.com/mcp`. Leave fields for a client ID or secret empty.
3. The AI app opens your dashboard. Look at the website that gets the access, choose what the app may
   do, and press **Let it in**.

The app gets a key for an AI under **API keys**. Delete that key to end its access.
Switching the address off does not end it, because the key still works for the API.

- The AI app must reach your dashboard over the internet, with a certificate that everybody trusts.
- What the app reads goes to the company behind it.
- An app that sends people back to another program, such as `cursor://`, cannot sign in this way. Use
  `podnest mcp` there.
- This was not yet tried with ChatGPT and claude.ai themselves, only with the official MCP library.

## What an AI may do

A risky change waits until a person [approves it](/docs/teams/approvals/). The first team can allow
some actions without asking. What is deleted stays in the bin for 7 days.

:::caution
Text in a log or a repository can try to trick an AI. Keep the approvals on for anything you cannot
get back.
:::
