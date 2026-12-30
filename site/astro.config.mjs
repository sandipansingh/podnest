import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
  integrations: [
    starlight({
      title: 'Podnest',
      description: 'A free, open source, self-hosted deployment platform. In development.',
      customCss: ['./src/styles/theme.css'],
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/sandipansingh/podnest' }],
      sidebar: [
        { label: 'Start', items: ['status', 'features', 'requirements'] },
        { label: 'How it will work', items: ['how-it-works', 'security'] },
        { label: 'Project', items: ['contributing'] },
      ],
    }),
  ],
});
