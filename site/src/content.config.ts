import { defineCollection } from 'astro:content';
import { docsLoader } from '@astrojs/starlight/loaders';
import { docsSchema } from '@astrojs/starlight/schema';

// Every docs page lives under /docs/. The other pages of the website are in src/pages.
const address = (entry: string) => {
  const slug = entry.replace(/\.\w+$/, '').replace(/(^|\/)index$/, '').toLowerCase();
  return slug ? `docs/${slug}` : 'docs';
};

export const collections = {
  docs: defineCollection({
    loader: docsLoader({ generateId: ({ entry }) => address(entry) }),
    schema: docsSchema(),
  }),
};
