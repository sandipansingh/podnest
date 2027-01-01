---
title: Passwords, IP rules, redirects and own pages
description: Guard an app, lead paths elsewhere, add headers, or show a maintenance page.
sidebar:
  order: 4
---

Open the app and choose **Site rules**. The rules cover all addresses of the app.

- **Maintenance:** visitors see a maintenance page instead of the app.
- **Password:** at least 8 characters. Use a long one, because Podnest does not limit how often
  somebody can try.
- **IP addresses:** **Only let in** or **Keep out**, one address or range per line, such as
  `203.0.113.0/24`.
- **Bots:** keep out programs that collect pages for AI, known break-in tries such as `/.env`, and
  other bots by a part of their name. **Closed paths** are closed for everybody, with all below them.
- **Redirects:** lead visitors of `/old` to `/new` or to `https://example.com/new`. `/old/*` covers
  everything below it, and `/new/*` keeps the rest of the path. The first that fits wins. **For good**
  (308) stays in people's browsers, so try it without first.
- **Compression:** HTML, CSS, JSON and other texts get smaller on their way, so pages load faster on
  slow lines. It is off at first. If your app compresses already, nothing changes.
- **Search engines:** the free address from Podnest and the addresses of previews and single deploys ask
  search engines not to list them (`X-Robots-Tag: noindex`). Your own domains never do. If your app has
  no domain of its own and people should find it, choose **Let search engines list it**. A header
  `X-Robots-Tag` that you set yourself wins. Copies and previews of the app start without this choice.
- **Headers:** added to every answer. A header on a domain wins over one here.
- **Own pages:** your HTML for errors and maintenance, up to 64 KB. Programs still get what the app
  answers.

## One password for a whole environment

Close all apps of an environment at once, such as everything in staging. Open the project, choose **Settings**, then
**Who may visit**, and change the whole project or one environment:

- **Everyone:** the default. Nothing changes for your apps.
- **People who know a password:** one name and password for all apps.
- **People who sign in to Podnest:** each app lets in only people who can see it in Podnest.

An environment without a choice of its own follows the project. So you can close the project and leave only production open.
New apps, Compose projects and previews are closed from their first deploy. A preview follows the environment of its app.

An app can be stricter than its environment, never more open: a password on the app takes the place of the shared
password, and an app with its own [login gate](/docs/domains/addresses/) keeps it. Programs that call a closed app need the
password too, and with the sign-in they are refused. Think of webhooks and payment services.

An app that you move to an environment without this is open again. Podnest says so before you confirm. A copy stays closed.

## Good to know

**Bots** works from version 0.1.5-preview.5. It is a simple filter, not a full firewall. A bot that lies about its name gets through.
AI search and assistants that a person sends still get in. Add their names if you do not want them.
WordPress paths such as `/wp-login.php` are not on the list of break-in tries, because a WordPress site
needs them. If your app is not WordPress, add them to the closed paths. The addresses of single deploys
do not have this filter. If a service such as Cloudflare keeps copies of your pages, bots can get those.

**Compression and secrets:** where a page shows a secret next to text that somebody else wrote, the size
of the answer can help to guess the secret. So Podnest does not compress what another site asks for in
the name of a signed-in visitor, or what a browser asks for with a cookie without saying who asks, as
old ones do. Leave compression off if secrets still worry you. Images, videos, archives, CSV files, live events and parts of files stay as they are.

**IPv6:** at first, Podnest cannot tell IPv6 visitors apart, so an app with IP rules refuses all of them, and
apps and request logs see an address of Docker. If your server has IPv6, run
`sudo podnest-admin ipv6-visitors on` there. All sites pause for a few seconds. To undo it, use `off`.
If a service such as Cloudflare passes visitors on, Podnest may see its address instead.
For your own web server or another CDN, see [Behind another web server or CDN](/docs/domains/behind-a-proxy/).
