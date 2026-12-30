import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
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
      },
      customCss: [
        '@fontsource-variable/inter-tight',
        '@fontsource-variable/jetbrains-mono',
        './src/styles/theme.css',
      ],
      expressiveCode: {
        themes: ['github-dark'],
        styleOverrides: { codeBackground: 'var(--panel)', borderColor: 'var(--line)' },
      },
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/sandipansingh/podnest' }],
      sidebar: [
        { label: 'Start', items: ['status', 'features', 'requirements'] },
        { label: 'How it will work', items: ['how-it-works', 'security'] },
        { label: 'Project', items: ['contributing'] },
      ],
    }),
  ],
});
