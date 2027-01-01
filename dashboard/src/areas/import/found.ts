import type { CoolifyInstall, DokployExport, ImportItem, ImportedRules } from '../../api/schema'

export type Source = 'coolify' | 'dokploy'

/** What was typed in. It holds a token or passphrase, so it only lives while the page is open. */
export type Wish =
  { source: 'coolify'; body: CoolifyInstall } | { source: 'dokploy'; body: DokployExport }

export type Preview = { items: ImportItem[]; warnings: string[] }

/** Reads the answer of an import that was only shown. */
export function previewOf(answer: unknown): Preview | undefined {
  const { change } = (answer ?? {}) as { change?: { after?: unknown; warnings?: unknown } }
  const { items } = (change?.after ?? {}) as { items?: unknown }
  if (!Array.isArray(items)) return undefined
  const warnings = Array.isArray(change?.warnings) ? change.warnings.map(String) : []
  return { items, warnings }
}

/** What came back when it was started: it is done, or waits for a person who may approve it. */
export function startedOf(answer: unknown): { id?: string; planId?: string } {
  const { id, plan_id } = (answer ?? {}) as { id?: unknown; plan_id?: unknown }
  return {
    id: typeof id === 'string' ? id : undefined,
    planId: typeof plan_id === 'string' ? plan_id : undefined,
  }
}

/** Both importers use these words in a note if a person has to type something in. */
const byHand = (note: string) => /\bby hand\b/.test(note)

export type Sorted = {
  /** What is created, by place. */
  places: { project: string; environment: string | undefined; items: ImportItem[] }[]
  leftOut: ImportItem[]
  toType: { item: ImportItem; note: string }[]
  /** Notes about projects and environments themselves. */
  notes: string[]
}

/** Sorts it by what a person has to know. A note that asks for something is not shown twice. */
export function sort(items: ImportItem[]): Sorted {
  const sorted: Sorted = { places: [], leftOut: [], toType: [], notes: [] }
  for (const item of items) {
    const asks = item.notes.filter(byHand)
    sorted.toType.push(...asks.map((note) => ({ item, note })))
    const rest = { ...item, notes: item.notes.filter((note) => !byHand(note)) }
    if (item.state === 'left_out') {
      // Here the note is the reason, so all of them stay.
      sorted.leftOut.push(item)
    } else if (item.kind === 'project' || item.kind === 'environment') {
      sorted.notes.push(...rest.notes.map((note) => `${item.name}: ${note}`))
    } else {
      const environment = item.environment ?? undefined
      const place = sorted.places.find(
        (one) => one.project === item.project && one.environment === environment,
      )
      if (place) place.items.push(rest)
      else sorted.places.push({ project: item.project, environment, items: [rest] })
    }
  }
  return sorted
}

const KINDS: Record<string, [one: string, many: string]> = {
  project: ['project', 'projects'],
  environment: ['environment', 'environments'],
  app: ['app', 'apps'],
  database: ['database', 'databases'],
  compose: ['Compose project', 'Compose projects'],
}

/** The server may know more kinds than this page. */
export const kindInWords = (kind: string) => KINDS[kind]?.[0] ?? kind

/** Such as `1 project, 2 environments and 8 apps`. */
export function countInWords(items: ImportItem[]): string {
  const counts = new Map<string, number>()
  for (const { kind, state } of items) {
    if (state !== 'left_out') counts.set(kind, (counts.get(kind) ?? 0) + 1)
  }
  const words = [...counts].map(
    ([kind, count]) => `${count} ${(KINDS[kind] ?? [kind, kind])[count === 1 ? 0 : 1]}`,
  )
  const last = words.pop() ?? ''
  return words.length > 0 ? `${words.join(', ')} and ${last}` : last
}

/** What visitors of the site get. */
export function rulesInWords(rules: ImportedRules): string[] {
  const { allow_ips, block_ips, headers, pages, redirects = [], compress, bots, searchable } = rules
  const own = Object.keys(pages)
  return [
    allow_ips.length > 0 && `Only visitors from these addresses get in: ${allow_ips.join(', ')}`,
    block_ips.length > 0 && `These addresses are kept out: ${block_ips.join(', ')}`,
    ...Object.entries(headers).map(
      ([name, value]) => `Each answer has the header ${name}: ${value}`,
    ),
    ...redirects.map(({ from, to }) => `Visitors of ${from} are sent on to ${to}`),
    compress === true && 'Its answers get smaller on their way',
    searchable === true && 'Search engines may list its free address',
    bots?.ai && 'Bots that collect pages for AI are kept out',
    bots?.probes && 'Known break-in tries are kept out',
    bots?.names?.length && `Bots with these names are kept out: ${bots.names.join(', ')}`,
    bots?.paths?.length && `Nobody gets to these paths: ${bots.paths.join(', ')}`,
    own.length > 0 && `It has own pages for: ${own.join(', ')}`,
  ].filter((line) => typeof line === 'string')
}

const text = (form: FormData, name: string) => String(form.get(name) ?? '').trim()

/** Turns the form into a request. */
export async function readForm(source: Source, form: FormData, team: string): Promise<Wish> {
  const place = {
    team_id: text(form, 'team_id') || team,
    ...(text(form, 'server_id') && { server_id: text(form, 'server_id') }),
  }
  if (source === 'dokploy') {
    const file = form.get('export')
    const passphrase = String(form.get('passphrase') ?? '')
    const content = file instanceof Blob ? await file.text() : ''
    return { source, body: { ...place, export: content, passphrase } }
  }
  const projects = text(form, 'projects')
    .split('\n')
    .map((name) => name.trim())
    .filter(Boolean)
  return {
    source,
    body: { ...place, url: text(form, 'url'), token: text(form, 'token'), projects },
  }
}
