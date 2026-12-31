import { defineCollection } from 'astro:content';
import { docsLoader } from '@astrojs/starlight/loaders';
import { docsSchema } from '@astrojs/starlight/schema';

// Every docs page lives under /docs/. The start page of the website stays at /.
const address = (entry: string) => {
  const slug = entry.replace(/\.\w+$/, '').replace(/(^|\/)index$/, '').toLowerCase();
  return slug ? `docs/${slug}` : 'index';
};

export const collections = {
  docs: defineCollection({
    loader: docsLoader({ generateId: ({ entry }) => address(entry) }),
    schema: docsSchema(),
  }),
};
