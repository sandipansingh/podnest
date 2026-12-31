import { REPO } from './site';

type Link = { text: string; href: string; icon?: string; about?: string };

export const menu: { text: string; href?: string; links?: Link[] }[] = [
  {
    text: 'Features',
    links: [
      { text: 'Build and deploy', href: '/#deploy', icon: 'rocket', about: 'From a push to a live address' },
      { text: 'Go back', href: '/#rollback', icon: 'undo-2', about: 'An earlier version, without a new build' },
      { text: 'AI with approval', href: '/#agents', icon: 'bot', about: 'A plan first, then your yes' },
      { text: 'Data and backups', href: '/#data', icon: 'database', about: 'Databases, and copies that are tested' },
      { text: 'One-click services', href: '/#services', icon: 'layout-grid', about: 'Open source apps, ready to run' },
      { text: 'Security', href: '/#security', icon: 'shield-check', about: 'Company login, roles and history' },
    ],
  },
  { text: 'Docs', href: '/docs/' },
  { text: 'Status', href: '/docs/features/' },
  { text: 'FAQ', href: '/#faq' },
];

export const footer: { title: string; links: Link[] }[] = [
  { title: 'Product', links: menu[0].links! },
  {
    title: 'Docs',
    links: [
      { text: 'Status', href: '/docs/status/' },
      { text: 'All features', href: '/docs/features/' },
      { text: 'Requirements', href: '/docs/requirements/' },
      { text: 'How it works', href: '/docs/how-it-works/' },
      { text: 'Security model', href: '/docs/security/' },
    ],
  },
  {
    title: 'Project',
    links: [
      { text: 'GitHub', href: REPO },
      { text: 'Contributing', href: '/docs/contributing/' },
      { text: 'License', href: `${REPO}/blob/main/LICENSE` },
      { text: 'Reused code', href: `${REPO}/blob/main/THIRD_PARTY.md` },
      { text: 'Report a security problem', href: `${REPO}/blob/main/SECURITY.md` },
    ],
  },
];
