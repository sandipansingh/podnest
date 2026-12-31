// The one-click services that passed the start test, with the marks we have for them.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import * as icons from 'simple-icons';

const root = join(process.cwd(), '../templates');
const read = (path: string) => JSON.parse(readFileSync(path, 'utf8'));
const bare = (name: string) => name.toLowerCase().replace(/[^a-z0-9]/g, '');
const marks = new Map(Object.entries(icons).map(([key, icon]) => [bare((icon as { title: string }).title), { key, title: (icon as { title: string }).title }]));

// The two collections name the same thing in many ways.
const same: Record<string, string> = {
  databases: 'database', authentication: 'auth', documentation: 'documents', 'file-manager': 'files', 'file-sharing': 'files', 'file-storage': 'files',
  'file-sync': 'files', file: 'files', storage: 'files', messaging: 'chat', budget: 'finance', budgeting: 'finance', bookkeeping: 'finance', invoicing: 'finance',
  development: 'devtools', developer: 'devtools', observability: 'monitoring', music: 'media', photos: 'media', notes: 'productivity', tasks: 'productivity',
  'task-tracking': 'productivity', kanban: 'productivity', 'project-management': 'productivity', workflow: 'automation', blog: 'cms', wiki: 'documents',
};

export type Service = { slug: string; name: string; about: string; kind: string; tags: string[]; version: string; docs?: string; from: string; license: string; compose: string; mark?: string };

export const services: Service[] = readdirSync(join(root, 'checks'))
  .filter((file) => file.endsWith('.json'))
  .flatMap((file): Service[] => {
    const slug = file.slice(0, -5);
    const check = read(join(root, 'checks', file));
    const path = join(root, 'catalog', slug, 'template.json');
    if (check.ok !== true || !existsSync(path)) return [];
    const template = read(path);
    if (template.version !== check.version) return [];
    const mark = marks.get(bare(template.name)) ?? marks.get(bare(slug)) ?? marks.get(bare(template.name.split(/ with(?:out)? /i)[0]));
    const kind = String(template.category ?? 'other').toLowerCase();
    return [{
      slug, name: bare(mark?.title ?? '') === bare(template.name) ? mark!.title : template.name, about: template.description ?? '', kind: same[kind] ?? kind, tags: (template.tags ?? []).slice(0, 4), version: template.version,
      docs: /^https:\/\//.test(template.docs ?? '') ? template.docs : undefined, from: template.source.collection === 'coolify' ? 'Coolify' : 'Dokploy', license: template.source.license,
      compose: readFileSync(join(root, 'catalog', slug, 'compose.yaml'), 'utf8'), mark: mark?.key,
    }];
  })
  .sort((a, b) => a.name.localeCompare(b.name, 'en', { sensitivity: 'base' }));

// Both collections have some services, and some come in several versions.
const names = services.map(({ name }) => name.toLowerCase());
for (const [i, service] of services.entries()) {
  if (names.filter((name) => name === names[i]).length > 1) service.name += ` (${service.slug})`;
}

const count = new Map<string, number>();
for (const { kind } of services) count.set(kind, (count.get(kind) ?? 0) + 1);
/** The kinds with at least four services, the largest first. */
export const kinds = [...count].filter(([, n]) => n > 3).sort((a, b) => b[1] - a[1]).map(([kind]) => kind);
