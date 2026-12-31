// Every docs page as Markdown, for the copy button and for AI apps.
import { getCollection } from 'astro:content';
import type { APIRoute } from 'astro';

export async function getStaticPaths() {
  return (await getCollection('docs')).map((page) => ({ params: { page: page.id }, props: { page } }));
}

export const GET: APIRoute = ({ props }) => {
  const { data, body = '' } = props.page;
  const text = body.replace(/^import .*$\n?/gm, '').trim();
  return new Response(`# ${data.title}\n\n${data.description ? `${data.description}\n\n` : ''}${text}\n`);
};
