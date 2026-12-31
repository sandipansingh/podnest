// The feature pages. `state` names entries of features.json, so each page shows how far they are.
import type { ImageMetadata } from 'astro';
import app from '../assets/shots/app.webp';
import backups from '../assets/shots/backups.webp';
import database from '../assets/shots/database.webp';
import deploy from '../assets/shots/deploy.webp';
import domains from '../assets/shots/domains.webp';
import project from '../assets/shots/project.webp';
import server from '../assets/shots/server.webp';

export type Feature = {
  slug: string; name: string; icon: string; tone: string; title: string[]; lead: string; shot: ImageMetadata; shows: string;
  cards: [icon: string, name: string, about: string][];
  steps: [name: string, about: string][];
  state: string[];
};

export const features: Feature[] = [
  {
    slug: 'deploys', name: 'Deploys', icon: 'rocket', tone: 'blue', shot: deploy, shows: 'One deploy with its log',
    title: ['Every push,', 'live in one go.'],
    lead: 'Podnest fetches the commit, builds it and starts it beside the version that is live. Visitors move over only when the new one answers.',
    cards: [
      ['wand-sparkles', 'Builds without a Dockerfile', 'Railpack looks at your code and finds out how to build it. A Dockerfile or a finished image works too.'],
      ['arrow-left-right', 'Old and new overlap', 'The old version finishes its open requests before it stops.'],
      ['undo-2', 'Go back without a build', 'While its image is kept, an earlier version is live again with the settings it had.'],
      ['git-pull-request', 'Previews', 'An own address for each pull request. It goes away when the pull request closes.'],
      ['list-checks', 'A command before going live', 'Run a migration first. If it fails, the old version stays.'],
      ['file-cog', 'Settings in the repository', 'A podnest.toml file changes together with the code.'],
    ],
    steps: [['Push', 'GitHub, GitLab, Bitbucket, Gitea, Forgejo, Azure DevOps or any Git address tells Podnest.'], ['Build', 'On your server, one after another, so that a build does not slow down your sites.'], ['Check', 'The new version must answer on its port, or on the health path you choose.'], ['Switch', 'Caddy sends new visitors to the new version.']],
    state: ['Deploy from GitHub when you push, with the result shown on the commit', 'Builds with Railpack, a Dockerfile, a static site or Nixpacks', 'Switch to a new version without dropped requests', 'One-click rollback without rebuilding', 'A preview for every pull request or branch, with a masked copy of the database', 'Settings as a file in your repository'],
  },
  {
    slug: 'databases', name: 'Databases', icon: 'database', tone: 'green', shot: database, shows: 'Internet access of a database',
    title: ['The database', 'next to the app.'],
    lead: 'Ten kinds of databases, each with its own password, limits and private network. Apps reach them by name.',
    cards: [
      ['layers', 'Ten kinds', 'PostgreSQL, MySQL, MariaDB, MongoDB, Redis, Valkey, KeyDB, Dragonfly, ClickHouse and libSQL.'],
      ['lock', 'Closed at first', 'Nobody on the internet reaches a new database. You open it, and close it again, with one button.'],
      ['key-round', 'New password in one step', 'Change it when somebody leaves, and see which apps need it.'],
      ['gauge', 'Limits', 'Give each database its share of memory and processor.'],
      ['cable', 'From your computer', 'The podnest dev command opens a private tunnel, so the port can stay closed.'],
      ['archive-restore', 'Backups from the same page', 'Plans, copies and restoring are one tab away.'],
    ],
    steps: [['Choose', 'Pick the kind and the version.'], ['Connect', 'Copy the address into an env var, or let Podnest link it.'], ['Keep', 'Make a plan for backups and choose where they go.']],
    state: ['PostgreSQL, MySQL, MariaDB, MongoDB, Redis and libSQL', 'Valkey, KeyDB, Dragonfly, ClickHouse and SQLite', 'Encrypted database connections and password change'],
  },
  {
    slug: 'backups', name: 'Backups', icon: 'archive', tone: 'cyan', shot: backups, shows: 'Backups with their checks',
    title: ['Backups that were', 'restored once already.'],
    lead: 'A copy that nobody tried is a hope. Podnest restores each one in a safe place and tells you whether it works.',
    cards: [
      ['clock', 'On a schedule', 'Every hour, day or week, in your time zone. A missed one runs after the start.'],
      ['shield-check', 'Encrypted', 'Copies are encrypted before they leave your server.'],
      ['cloud-upload', 'Where you want them', 'Storage that speaks S3, an SFTP or WebDAV server, or a folder.'],
      ['circle-check', 'Checked', 'Each check says passed or failed, and why.'],
      ['save', 'A copy before a deploy', 'Going back can bring the database along.'],
      ['life-buoy', 'When the server is lost', 'With the recovery file, Podnest and its backups come back on a new server.'],
    ],
    steps: [['Plan', 'Choose the database, the time and how many copies to keep.'], ['Copy', 'Podnest makes the copy, encrypts it and sends it away.'], ['Check', 'It restores the copy next to your apps, without touching them.'], ['Restore', 'You see what will be replaced before you say yes.']],
    state: ['Scheduled, encrypted backups to S3-type storage, SFTP and WebDAV', 'Every backup restored and checked automatically', 'Database saved before a deploy changes it, with rollback that can include it'],
  },
  {
    slug: 'domains', name: 'Domains and HTTPS', icon: 'globe', tone: 'blue', shot: domains, shows: 'All domains and what is left to do',
    title: ['Your domain,', 'with HTTPS by itself.'],
    lead: 'Add a domain, copy one DNS record, and Podnest gets the certificate and renews it. If something is wrong, it says which record.',
    cards: [
      ['badge-check', 'Certificates', 'Made and renewed for you, or bring your own.'],
      ['search-check', 'DNS checks', 'Podnest looks up the record and tells you what it found.'],
      ['corner-up-right', 'Redirects', 'From www to the bare domain, or from an old name to a new one.'],
      ['lock-keyhole', 'A login in front', 'Put a sign-in or a password before any app.'],
      ['construction', 'Your own pages', 'A maintenance page and error pages in your words.'],
      ['cloud', 'Without a public address', 'Reach apps through a Cloudflare Tunnel.'],
    ],
    steps: [['Add', 'Type the domain and choose the app.'], ['Point', 'Copy the record to where you manage your DNS.'], ['Done', 'The certificate comes by itself.']],
    state: ['Automatic HTTPS, custom domains and redirects', 'Wildcard addresses through Cloudflare', 'Own certificates, password protection, header, path and IP rules', 'Maintenance page and your own error pages', 'Cloudflare Tunnel for servers with no public address', 'A sign-in gate in front of any app'],
  },
  {
    slug: 'monitoring', name: 'Monitoring and logs', icon: 'activity', tone: 'orange', shot: server, shows: 'One server at a glance',
    title: ['Know it', 'before your visitors do.'],
    lead: 'What every server and app uses, live logs, and a message where you read it.',
    cards: [
      ['chart-line', 'Usage', 'Graphs for each server, and the latest numbers of each app.'],
      ['scroll-text', 'Live logs', 'Search them, filter them, or download them. Known secrets are hidden.'],
      ['bell', 'Alerts', 'Email, Slack, Discord, Telegram, webhooks and more.'],
      ['hard-drive', 'A full disk', 'Podnest warns you early, and keeps room so that you can still clean up.'],
      ['users', 'Visitors', 'Request logs and visitor counts for an app, off until you want them.'],
      ['send', 'Logs elsewhere', 'Send the logs of an app to Loki and other places.'],
    ],
    steps: [['Look', 'Each server and app has its numbers on its own page.'], ['Choose', 'Say when you want a message, and where.'], ['Act', 'Open the log or a terminal from the same page.']],
    state: ['Usage (graphs for servers only), request logs, visitor analytics, uptime checks and alerts', 'Live build and app logs', 'Email, Slack, Discord, Telegram and webhook notifications', 'Log and metric export, such as OpenTelemetry, Loki and Prometheus'],
  },
  {
    slug: 'access', name: 'Teams and access', icon: 'users', tone: 'violet', shot: app, shows: 'An app, with only what your role may do',
    title: ['Company login,', 'without a company price.'],
    lead: 'SAML, OIDC, SCIM, own roles and the full history are in the one edition that everybody gets.',
    cards: [
      ['building-2', 'Company login', 'SAML and OIDC, and if you want, no other way in.'],
      ['refresh-cw', 'SCIM', 'People come and go with your directory.'],
      ['fingerprint', 'Passkeys', 'And two-factor codes, with a list of open sessions.'],
      ['user-cog', 'Your own roles', 'Rights for a project or only one environment.'],
      ['history', 'History', 'Who changed what and when, to search and to export.'],
      ['sliders-horizontal', 'Limits', 'How much a team may use. Members cannot raise it.'],
    ],
    steps: [['Invite', 'By link, or through your directory.'], ['Give a role', 'Use a ready one or make your own.'], ['Look back', 'Each change is in the history, and most can be undone.']],
    state: ['Company sign-in with OIDC and SAML, forced SSO and SCIM', 'Custom roles, access per project and several teams', 'Passkeys, session list and ownership handover', 'Audit log screen with search and export', 'Resource limits that members cannot raise', 'Undo for settings changes, and a 7-day bin for deleted items'],
  },
  {
    slug: 'ai', name: 'AI with approval', icon: 'bot', tone: 'pink', shot: project, shows: 'What an AI sees is what you see',
    title: ['An AI may plan.', 'A person decides.'],
    lead: 'Connect Claude, Cursor or another app that speaks MCP. It works with its own key, and what is risky waits for you.',
    cards: [
      ['plug', 'Built-in MCP server', 'The podnest mcp command connects an AI app on your computer.'],
      ['key-round', 'Its own key', 'The AI never gets more rights than the key you made for it.'],
      ['shield-question', 'It asks before it deletes', 'You see the plan and say yes or no.'],
      ['history', 'On record', 'The history shows what the AI did.'],
      ['eye-off', 'Secrets stay secret', 'Env values that Podnest knows are hidden in logs.'],
      ['terminal', 'Or without an AI', 'The same work from the command line, the SDK or Terraform.'],
    ],
    steps: [['Make a key', 'Choose what the AI may do.'], ['Connect', 'Paste a few lines into your AI app.'], ['Approve', 'Risky changes wait in the dashboard until you answer.']],
    state: ['MCP server, where a person approves what an AI wants to change', 'API keys and generated API docs', 'Command line tool', 'TypeScript SDK and API-only mode'],
  },
  {
    slug: 'servers', name: 'Several servers', icon: 'server', tone: 'orange', shot: server, shows: 'A server that was added over SSH',
    title: ['One dashboard,', 'all your servers.'],
    lead: 'Add a server over SSH and choose where each app runs. Nothing extra has to stay running there.',
    cards: [
      ['terminal', 'Over SSH', 'Podnest needs an address and a key. It sets up Docker if it is missing.'],
      ['hammer', 'Builds on GitHub', 'Build on GitHub’s machines and leave your server free.'],
      ['shopping-cart', 'Order one', 'From Hetzner, DigitalOcean, Vultr or Hostinger, with the price in front of you.'],
      ['shield', 'Safety', 'Firewall, SSH settings and updates of a server.'],
      ['truck', 'Move an app', 'Bring an app to another server, through the API for now.'],
      ['cpu', 'x86 and ARM', 'Both kinds of processors work.'],
    ],
    steps: [['Add', 'With one command, over SSH, or order a new one.'], ['Check', 'Podnest looks whether the server is ready.'], ['Use', 'Choose it when you make an app.']],
    state: ['Several servers over SSH', 'A separate build server', 'Create servers at Hetzner, DigitalOcean, Vultr or Hostinger', 'One app on several servers with shared traffic', 'Move an app between servers (API only, no screen yet)', 'Server safety: firewall, Fail2ban, updates, CrowdSec and image scans'],
  },
];
