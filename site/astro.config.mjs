import { existsSync, readdirSync } from 'node:fs';
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

// A folder without pages is left out of the menu until its first page arrives.
const written = (folder) => {
  const path = new URL(`./src/content/docs/${folder}/`, import.meta.url);
  return existsSync(path) && readdirSync(path, { recursive: true }).some((file) => /\.mdx?$/.test(file));
};
const group = (label, folder) =>
  written(folder) ? [{ label, collapsed: true, items: [{ autogenerate: { directory: folder } }] }] : [];

// The picture that chats and social sites show for a link.
const picture = [
  ['og:image', 'https://podnest.dev/link.png'], ['og:image:width', '1200'], ['og:image:height', '630'],
  ['og:image:alt', 'Podnest. Your apps, on your own server.'], ['twitter:image', 'https://podnest.dev/link.png'],
];

export default defineConfig({
  site: 'https://podnest.dev',
  integrations: [
    starlight({
      title: 'Podnest',
      description: 'A free, open source, self-hosted deployment platform. In development.',
      logo: { src: '../dashboard/design/logo/logo-white.svg', replacesTitle: true },
      // A black mark on white. Safari puts a white box behind a dark icon when its tabs are dark.
      favicon: '/tab-icon.svg',
      disable404Route: true,
      head: [
        { tag: 'link', attrs: { rel: 'icon', href: '/tab-icon-96.png', sizes: '96x96', type: 'image/png' } },
        { tag: 'link', attrs: { rel: 'apple-touch-icon', href: '/app-icon-180.png' } },
        { tag: 'link', attrs: { rel: 'manifest', href: '/site.webmanifest' } },
        { tag: 'meta', attrs: { name: 'theme-color', content: '#000000' } },
        ...picture.map(([name, content]) => ({ tag: 'meta', attrs: { [name.startsWith('og:') ? 'property' : 'name']: name, content } })),
      ],
      components: {
        ThemeProvider: './src/components/ThemeProvider.astro',
        ThemeSelect: './src/components/ThemeSelect.astro',
        Header: './src/components/docs/Header.astro',
        SiteTitle: './src/components/docs/SiteTitle.astro',
        SocialIcons: './src/components/docs/SocialIcons.astro',
        Pagination: './src/components/docs/Pagination.astro',
        TableOfContents: './src/components/docs/TableOfContents.astro',
        PageTitle: './src/components/docs/PageTitle.astro',
      },
      customCss: [
        '@fontsource-variable/inter-tight',
        '@fontsource-variable/jetbrains-mono',
        './src/styles/theme.css',
      ],
      expressiveCode: {
        themes: ['github-dark'],
        styleOverrides: { codeBackground: 'var(--panel)', borderColor: 'var(--line)', borderRadius: '12px', codeFontFamily: 'var(--sl-font-mono)', codeFontSize: '13px', codeLineHeight: '22px', frames: { terminalBackground: 'var(--panel)', shadowColor: 'transparent', editorActiveTabIndicatorTopColor: 'transparent', terminalTitlebarBackground: 'var(--panel)', editorTabBarBackground: 'var(--panel)', editorActiveTabBackground: 'var(--panel)', editorTabBarBorderBottomColor: 'var(--line)', terminalTitlebarBorderBottomColor: 'var(--line)' } },
      },
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/sandipansingh/podnest' }],
      // One folder per group, so a new page appears by itself.
      sidebar: [
        { label: 'Get started', items: ['docs', ...group('', 'get-started').flatMap((it) => it.items)] },
        ...group('Apps', 'apps'),
        ...group('Domains', 'domains'),
        ...group('Databases', 'databases'),
        ...group('Compose and services', 'compose'),
        ...group('Git', 'git'),
        ...group('Servers', 'servers'),
        ...group('Teams and security', 'teams'),
        ...group('Integrations', 'integrations'),
        ...group('CLI and API', 'tools'),
        ...group('Run Podnest', 'operate'),
        ...group('Guides', 'guides'),
        {
          label: 'Project',
          items: ['status', 'features', 'requirements', 'how-it-works', 'security', 'contributing'].map((page) => `docs/${page}`),
        },
      ],
    }),
  ],
});
