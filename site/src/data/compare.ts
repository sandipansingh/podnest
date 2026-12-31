// Facts about other tools were read on their own pages on the date below. Check them again before
// changing a line, and keep the source next to it.
export const READ_ON = '31 December 2026';

export type Compare = { slug: string; name: string; short: string; lead: string; ours: string[]; theirs: string[]; rows: [what: string, podnest: string, other: string][]; sources: [string, string][] };

export const compare: Compare[] = [
  {
    slug: 'dokploy', name: 'Dokploy', short: 'Both run on your own server. In Dokploy, company features need a license.',
    lead: 'Dokploy is a mature, popular platform for your own server. Podnest is new, and puts everything into one free edition.',
    ours: ['You need company login, own roles or the full history without buying a license', 'You want each backup restored once as a test', 'You have a small server and care about every megabyte'],
    theirs: ['You need something that many people already use in production today', 'You want a hosted version, or paid support', 'You run Docker Swarm'],
    rows: [
      ['Company login (SAML, OIDC)', 'Included', 'Enterprise license'], ['SCIM', 'Included', 'Enterprise license'], ['Own roles', 'Included', 'Enterprise license'],
      ['Audit log', 'Included', 'Enterprise license'], ['Limits that members cannot raise', 'Included', 'Enterprise license'], ['Your own name and logo', 'Included', 'Enterprise license'],
      ['Company login in front of an app', 'Included', 'Enterprise license'], ['Hosted version', 'No', 'Yes, Dokploy Cloud'], ['Docker Swarm', 'Planned', 'Yes'],
      ['Web server in front', 'Caddy', 'Traefik'], ['Written in', 'Rust', 'TypeScript'], ['Move over', 'Imports a Dokploy export', '–'],
    ],
    sources: [['Dokploy docs: Enterprise', 'https://docs.dokploy.com/docs/core/enterprise'], ['Dokploy pricing', 'https://dokploy.com/pricing'], ['Dokploy on GitHub', 'https://github.com/Dokploy/dokploy']],
  },
  {
    slug: 'coolify', name: 'Coolify', short: 'Two free platforms with the same idea. Coolify has years and a large community on its side.',
    lead: 'Coolify is free too, with nothing behind a paywall. The difference is in how the two work, and in how long they have existed.',
    ours: ['You want to make your own roles, down to one environment', 'You want each backup restored once as a test', 'You want an AI to ask a person before it deletes something'],
    theirs: ['You need something with years of use behind it today', 'You want a large community to ask', 'You want a hosted version'],
    rows: [
      ['Price on your own server', 'Free, everything included', 'Free, everything included'], ['Roles', 'Your own roles, per project and environment', 'Owner, Admin and Member, with access levels per project, environment or resource'],
      ['Audit log', 'Yes', 'Yes'], ['Backups to', 'S3, SFTP, WebDAV or a folder', 'S3, SFTP, FTPS or WebDAV'], ['Hosted version', 'No', 'Yes, Coolify Cloud'],
      ['Docker Swarm', 'Planned', 'Deprecated'], ['Web server in front', 'Caddy', 'Traefik or Caddy'], ['Written in', 'Rust', 'PHP'], ['Move over', 'Connects to Coolify and imports', '–'],
    ],
    sources: [['Coolify pricing', 'https://coolify.io/pricing'], ['Coolify docs: roles and permissions', 'https://coolify.io/docs/core/team/roles-and-permissions'], ['Docker Swarm', 'https://coolify.io/docs/core/infrastructure/scaling/docker-swarm'], ['Backups', 'https://coolify.io/docs/databases/backups'], ['Proxies', 'https://coolify.io/docs/core/networking/proxy/overview'], ['Coolify on GitHub', 'https://github.com/coollabsio/coolify']],
  },
  {
    slug: 'vercel', name: 'Vercel', short: 'Vercel runs the servers for you, all over the world. Podnest runs on the one you have.',
    lead: 'Vercel takes the servers off your hands and charges for use and seats. With Podnest, you run the server and pay only for that.',
    ours: ['You want one fixed price: that of your server', 'You run databases, workers and other programs next to your site', 'Your data must stay on a machine you choose'],
    theirs: ['You want your site close to visitors all over the world', 'You do not want to look after a server', 'You want new Next.js features on the first day'],
    rows: [
      ['You pay for', 'Your server', 'Seats and use'], ['Price', '$0', '$0 for Hobby. Pro has a monthly price, and use costs extra'], ['Company login (SAML)', 'Included', '$300 a month on Pro, included in Enterprise'],
      ['Audit log', 'Included', 'Enterprise'], ['Password in front of a site', 'Included', '$20 per project a month on Pro'], ['Who looks after the server', 'You', 'Vercel'],
      ['Close to visitors worldwide', 'No, where your server is', 'Yes'], ['Any program in a container', 'Yes', 'Made for websites and functions'], ['Open source', 'Yes, Apache 2.0', 'No. Next.js is'],
    ],
    sources: [['Vercel pricing', 'https://vercel.com/pricing']],
  },
];
