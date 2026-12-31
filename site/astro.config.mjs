import { existsSync, readdirSync } from 'node:fs';
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

// A folder without pages is left out of the menu until its first page arrives.
const written = (folder) => {
  const path = new URL(`./src/content/docs/${folder}/`, import.meta.url);
  return existsSync(path) && readdirSync(path, { recursive: true }).some((file) => /\.mdx?$/.test(file));
};
const group = (label, folder) =>
  written(folder) ? [{ label, items: [{ autogenerate: { directory: folder } }] }] : [];

export default defineConfig({
  site: 'https://podnest.dev',
  integrations: [
    starlight({
      title: 'Podnest',
      description: 'A free, open source, self-hosted deployment platform. In development.',
      logo: { src: '../dashboard/design/logo/logo-white.svg', replacesTitle: true },
      favicon: '/favicon.svg',
      head: [{ tag: 'link', attrs: { rel: 'apple-touch-icon', href: '/app-icon-180.png' } }],
      components: {
        ThemeProvider: './src/components/ThemeProvider.astro',
        ThemeSelect: './src/components/ThemeSelect.astro',
        Header: './src/components/docs/Header.astro',
        SiteTitle: './src/components/docs/SiteTitle.astro',
        SocialIcons: './src/components/docs/SocialIcons.astro',
        PageTitle: './src/components/docs/PageTitle.astro',
      },
      customCss: [
        '@fontsource-variable/inter',
        '@fontsource-variable/jetbrains-mono',
        './src/styles/theme.css',
      ],
      expressiveCode: {
        themes: ['github-dark'],
        styleOverrides: { codeBackground: 'var(--panel)', borderColor: 'var(--line)', borderRadius: '8px', codeFontFamily: 'var(--sl-font-mono)', codeFontSize: '13px', codeLineHeight: '22px', frames: { shadowColor: 'transparent', editorActiveTabIndicatorTopColor: 'transparent', terminalTitlebarBackground: 'var(--panel)', editorTabBarBackground: 'var(--panel)', editorActiveTabBackground: 'var(--panel)', editorTabBarBorderBottomColor: 'var(--line)', terminalTitlebarBorderBottomColor: 'var(--line)' } },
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
