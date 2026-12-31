// A list of all docs pages for AI apps (llmstxt.org).
import { getCollection } from 'astro:content';
import type { APIRoute } from 'astro';

export const GET: APIRoute = async () => {
  const pages = (await getCollection('docs')).sort((a, b) => a.id.localeCompare(b.id));
  const lines = pages.map((page) => `- [${page.data.title}](/${page.id}.md): ${page.data.description ?? ''}`);
  return new Response(`# Podnest\n\n> A free, open source platform for deploying apps and databases to your own server.\n\n## Docs\n\n${lines.join('\n')}\n`);
};
