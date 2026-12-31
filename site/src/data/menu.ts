import { REPO } from './site';
import { features } from './features';
import { compare } from './compare';

type Link = { text: string; href: string; icon?: string; about?: string };

const short: Record<string, string> = {
  deploys: 'From a push to a live address', databases: 'Ten kinds, next to your apps', backups: 'Copies that are tested', domains: 'Certificates by themselves',
  monitoring: 'Numbers, logs and alerts', access: 'Company login, roles, history', ai: 'A plan first, then your yes', servers: 'All of them in one place',
};
const parts: Link[] = features.map(({ slug, name, icon }) => ({ text: name, href: `/features/${slug}/`, icon, about: short[slug] }));

export const menu: { text: string; href?: string; links?: Link[] }[] = [
  { text: 'Features', links: parts },
  { text: 'Templates', href: '/templates/' },
  { text: 'Pricing', href: '/pricing/' },
  { text: 'Docs', href: '/docs/' },
  {
    text: 'Resources',
    links: [
      { text: 'Compare', href: '/compare/', icon: 'scale', about: 'Podnest and the others' },
      { text: 'Security', href: '/security/', icon: 'shield-check', about: 'How your server is protected' },
      { text: 'Status', href: '/docs/status/', icon: 'signal', about: 'What works today' },
      { text: 'Questions', href: '/#faq', icon: 'circle-question-mark', about: 'Short answers' },
    ],
  },
];

export const footer: { title: string; links: Link[] }[] = [
  { title: 'Features', links: parts },
  {
    title: 'Product',
    links: [
      { text: 'Templates', href: '/templates/' },
      { text: 'Pricing', href: '/pricing/' },
      { text: 'Security', href: '/security/' },
      { text: 'Status', href: '/docs/status/' },
    ],
  },
  { title: 'Compare', links: compare.map(({ slug, name }) => ({ text: `Podnest and ${name}`, href: `/compare/${slug}/` })) },
  {
    title: 'Docs',
    links: [
      { text: 'Start here', href: '/docs/' },
      { text: 'All features', href: '/docs/features/' },
      { text: 'Requirements', href: '/docs/requirements/' },
      { text: 'How it works', href: '/docs/how-it-works/' },
    ],
  },
  {
    title: 'Project',
    links: [
      { text: 'GitHub', href: REPO },
      { text: 'Contributing', href: '/docs/contributing/' },
      { text: 'License', href: `${REPO}/blob/main/LICENSE` },
      { text: 'Reused code', href: `${REPO}/blob/main/THIRD_PARTY.md` },
      { text: 'Privacy', href: '/privacy/' },
    ],
  },
];
