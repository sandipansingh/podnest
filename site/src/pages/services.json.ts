// All services, for the search on the landing page. It is loaded when somebody goes to the search field.
import { dress } from '../data/dress';
import { services } from '../data/services';

export const GET = () => new Response(JSON.stringify(services.map((service, n) => {
  const { slug, name, kind, tags } = service;
  return { slug, name, words: [slug, name, kind, ...tags].join(' ').toLowerCase(), ...dress(service, n) };
})), { headers: { 'content-type': 'application/json' } });
