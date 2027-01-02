import type { Deploy, Service, TeamTemplate, Template, TemplateVariable } from '../../api/schema'
import { summaryOf } from '../deploys/words'
import { troubleOf } from '../projects/words'

/** Only the first install and the version that runs are known. Others say how they began. */
export function titleOf(deploy: Deploy, version: string | null | undefined): string {
  if (deploy.number === 1) return 'First install'
  return deploy.live && version ? `Version ${version}` : summaryOf(deploy)
}

/** What a template asks for on the server, for the person who installs it. */
const NEEDS: Record<string, string> = {
  ports: 'Opens ports on the server that anyone can reach',
  docker_socket: 'Controls Docker, and with it the whole server',
  privileged: 'Has full power over the server',
  host_network: 'Uses the network of the server directly',
  host_pid: 'Sees every program on the server',
  host_path: 'Reads or changes folders of the server',
  devices: 'Uses devices of the server',
  cap_add: 'Gets extra rights on the server',
  gpu: 'Needs a graphics card',
}

export const needText = (need: string) => NEEDS[need] ?? need

/** The collections use about 80 categories, many for one service only. People choose from these. */
const GROUPS: Record<string, string[]> = {
  AI: ['ai', 'text-to-speech'],
  Websites: ['cms', 'blog', 'comments', 'e-commerce', 'php', 'q-and-a', 'wiki', 'documentation'],
  Work: [
    'productivity',
    'automation',
    'workflow',
    'finance',
    'budget',
    'budgeting',
    'bookkeeping',
    'invoicing',
    'crm',
    'helpdesk',
    'marketing',
    'calendar',
    'scheduling',
    'kanban',
    'tasks',
    'task-tracking',
    'project-management',
    'collaboration',
    'employee-onboarding',
    'inventory',
    'asset-tracking',
    'lms',
    'notes',
    'notepad',
    'markdown',
    'whiteboard',
    'drawing',
    'diagrams',
  ],
  Media: [
    'media',
    'music',
    'books',
    'photos',
    'image-hosting',
    'youtube',
    'downloads',
    'torrents',
    'surveillance',
    'gaming',
    'rss',
    'feed-reader',
  ],
  Files: [
    'file',
    'files',
    'file-manager',
    'file-sharing',
    'file-storage',
    'file-sync',
    'storage',
    'backup',
    'archive',
    'documents',
    'document-generation',
    'document-processing',
    'pdf',
    'pastebin',
  ],
  Databases: ['database', 'databases', 'redis', 'search', 'broker', 'celery'],
  Developers: [
    'devtools',
    'development',
    'developer',
    'backend',
    'api',
    'git',
    'python',
    'crawler',
    'feature-flag',
    'url-shortener',
  ],
  Monitoring: ['monitoring', 'observability', 'analytics', 'profiling', 'dashboard'],
  Security: [
    'security',
    'authentication',
    'auth',
    'privacy',
    'ssl',
    'cookies',
    'proxy',
    'networking',
  ],
  Chat: ['chat', 'messaging', 'email', 'matrix', 'social', 'newsletter'],
}

export function groupOf({ category }: { category?: string | null }): string {
  const wanted = category?.toLowerCase() ?? ''
  return Object.keys(GROUPS).find((group) => GROUPS[group]!.includes(wanted)) ?? 'Other'
}

/** A team's own template goes by its ID, and one from Podnest's list by its name. */
export const isOwn = (template: string) => template.startsWith('otpl_')

const wordsOf = (words: string) => words.toLowerCase().split(/\s+/).filter(Boolean)

/** The team's own, which the API gives in the order of their names. */
export function findOwn(all: TeamTemplate[], words: string): TeamTemplate[] {
  const wanted = wordsOf(words)
  return all.filter(({ name, description }) => {
    const text = `${name} ${description}`.toLowerCase()
    return wanted.every((word) => text.includes(word))
  })
}

/** The same rules as the search of the API, but without waiting for it. */
export function find(all: Template[], words: string, group: string): Template[] {
  const wanted = wordsOf(words)
  // Whoever writes a name wants that one first, not all that mention it.
  const inName = ({ name }: Template) =>
    wanted.filter((word) => name.toLowerCase().includes(word)).length
  return all
    .filter((one) => !group || groupOf(one) === group)
    .filter(({ slug, name, description, tags }) => {
      const text = [slug, name, description, ...tags].join(' ').toLowerCase()
      return wanted.every((word) => text.includes(word))
    })
    .toSorted((a, b) => inName(b) - inName(a) || a.name.localeCompare(b.name))
}

/** The groups that have a service, always in the same order. */
export const groupsOf = (all: Template[]) =>
  [...Object.keys(GROUPS), 'Other'].filter((group) => all.some((one) => groupOf(one) === group))

/** What a Compose file starts. `mark` is the end of the image's name, such as `postgres`. */
export function partsOf(compose: string): { name: string; image: string; mark: string }[] {
  const found: { name: string; image: string; mark: string }[] = []
  let inside = false
  let name = ''
  for (const line of compose.split('\n')) {
    if (/^\S/.test(line)) inside = line.startsWith('services:')
    if (!inside) continue
    name = /^ {2}["']?([\w.-]+)["']?:/.exec(line)?.[1] ?? name
    const image = /^ {4}image: ["']?([^\s"']+)/.exec(line)?.[1]
    if (image)
      found.push({
        name,
        image,
        mark: image
          .split('/')
          .at(-1)!
          .replace(/[:@].*/, ''),
      })
  }
  return found
}

/** Only what the person filled in or changed. Podnest knows the defaults. */
export function valuesOf(asked: TemplateVariable[], form: FormData): Record<string, string> {
  const filled = asked.map(({ name, default: given }) => {
    const value = form.get(`var ${name}`)
    return [name, typeof value === 'string' ? value : '', given ?? ''] as const
  })
  return Object.fromEntries(
    filled.filter(([, value, given]) => value !== given).map(([name, value]) => [name, value]),
  )
}

/** Only for links to pages, and never for something like `javascript:`. */
export const webAddress = (text: string | null | undefined) =>
  text && /^https?:\/\//i.test(text) ? text : undefined

type Settings = {
  template?: string
  registries?: string[]
  memory_mb?: number
  update?: object
  stopped?: boolean
}

const settingsOf = (service: Service) => (service.settings ?? {}) as Settings

export const templateOf = (service: Service) => settingsOf(service).template ?? ''

export const registriesOf = (service: Service) => settingsOf(service).registries ?? []

/** What a person chose. Without it, the template says how much. */
export const memoryOf = (service: Service) => settingsOf(service).memory_mb

/** Such as `1.5 GB`. A test measured it, so it is never exact. */
export function memoryText(mb: number): string {
  return mb < 1000 ? `${mb} MB` : `${Math.round((mb / 1024) * 10) / 10} GB`
}

/** Its env vars can stand in the names of its images. */
export const WHO_USES_THEM = 'update this service or change its env vars'

export const isStopped = (service: Service) => settingsOf(service).stopped === true

export type State = { word: string; look: 'live' | 'building' | 'failed' | 'asleep'; busy: boolean }

/** What a person sees first about an installed service. */
export function stateOf(service: Service, newest: Deploy | undefined): State {
  const runs = Boolean(service.live_deploy_id)
  const waiting = newest && !['ready', 'failed', 'canceled'].includes(newest.state)
  // The version is ready before it goes live, and is looked at once more in between.
  const between = newest?.state === 'ready' && newest.id !== service.live_deploy_id
  const trouble = troubleOf(runs && !isStopped(service), service)
  // Nothing can go on there, but what is on its way still keeps the buttons away.
  if (service.server_lost && trouble) {
    return { ...trouble, busy: Boolean(waiting || between || settingsOf(service).update) }
  }
  if (settingsOf(service).update && !waiting && !between) {
    return { word: 'Going back', look: 'building', busy: true }
  }
  if (waiting || between || !newest) {
    return { word: runs ? 'Updating' : 'Installing', look: 'building', busy: true }
  }
  if (runs && isStopped(service)) return { word: 'Stopped', look: 'asleep', busy: false }
  if (trouble) return { ...trouble, busy: false }
  if (runs) return { word: 'Running', look: 'live', busy: false }
  return { word: 'Not running', look: 'failed', busy: false }
}
