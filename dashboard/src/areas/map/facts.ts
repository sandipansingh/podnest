import type { MapDomain, MapService, ProjectMap } from '../../api/schema'
import type { Look } from '../../ui/Status'
import { stateOf } from '../domains/domain'
import { troubleOf } from '../projects/words'

/** A service that another one is connected to. */
export type Other = {
  id: string
  name: string
  envVars: string[]
  /** The name of its environment, if that is another one. */
  elsewhere: string | undefined
}

export type Status = { word: string; look: Look }

export type Item = {
  id: string
  name: string
  kind: MapService['kind']
  /** Only of a database, such as `postgres`. */
  engine: string | undefined
  /** What it is, such as `PostgreSQL database`. */
  what: string
  status: Status | undefined
  /** The address of its screen, if it has one. */
  to: string | undefined
  domains: { id: string; name: string; status: string; redirectTo: string | undefined }[]
  uses: Other[]
  usedBy: Other[]
}

/** One environment. */
export type Place = { id: string; name: string; items: Item[] }

const KINDS = { compose: 'Docker Compose', template: 'One-click service', app: 'App' }

const ENGINES: Record<string, string> = {
  postgres: 'PostgreSQL',
  mysql: 'MySQL',
  mariadb: 'MariaDB',
  mongodb: 'MongoDB',
  redis: 'Redis',
  valkey: 'Valkey',
  keydb: 'KeyDB',
  dragonfly: 'Dragonfly',
  clickhouse: 'ClickHouse',
  libsql: 'libSQL',
}

function whatOf({ kind, engine }: MapService) {
  if (kind !== 'database') return KINDS[kind]
  return engine ? `${ENGINES[engine] ?? engine} database` : 'Database'
}

/** Only what has deploys has a state. About a database, the map only knows when it is in trouble. */
export function statusOf(service: MapService): Status | undefined {
  const { kind, stopped, last_deploy: last } = service
  const live = service.live && !stopped
  if (!last && !service.live) {
    // A database has no deploys, but it can be gone with its server.
    if (kind === 'database') return troubleOf(!stopped, service)
    return { word: 'Not deployed', look: 'asleep' }
  }
  const trouble = troubleOf(live, service)
  if (service.server_lost && trouble) return trouble
  switch (last?.state) {
    case 'queued':
    case 'building':
    case 'starting':
    case 'checking':
      return { word: live ? 'Live, building' : 'Building', look: 'building' }
  }
  if (stopped) return { word: 'Stopped', look: 'asleep' }
  if (trouble) return trouble
  switch (last?.state) {
    case 'failed':
      return { word: live ? 'Live, deploy failed' : 'Failed', look: 'failed' }
    default:
      return live ? { word: 'Live', look: 'live' } : { word: 'Not live', look: 'asleep' }
  }
}

/** The page of a service, if its kind has one. */
export function screenOf(projectId: string, { id, kind }: { id: string; kind: string }) {
  if (kind === 'app') return `/projects/${projectId}/apps/${id}`
  if (kind === 'database') return `/databases/${id}`
  if (kind === 'template') return `/templates/installed/${id}`
  if (kind === 'compose') return `/compose/${id}`
  return undefined
}

const nameOf = ({ host, path }: MapDomain) => (path === '/' ? host : host + path)

/** Everything the map and the table show, by environment. */
export function places(projectId: string, map: ProjectMap): Place[] {
  const services = new Map(map.services.map((service) => [service.id, service]))
  const environments = new Map(map.environments.map((one) => [one.id, one.name]))
  const other = (id: string, from: MapService, envVars: string[]): Other[] => {
    const service = services.get(id)
    if (!service) return []
    const away = service.environment_id !== from.environment_id
    const elsewhere = away ? environments.get(service.environment_id) : undefined
    return [{ id, name: service.name, envVars, elsewhere }]
  }
  const item = (service: MapService): Item => ({
    id: service.id,
    name: service.name,
    kind: service.kind,
    engine: service.engine ?? undefined,
    what: whatOf(service),
    status: statusOf(service),
    to: screenOf(projectId, service),
    domains: map.domains
      .filter((domain) => domain.service_id === service.id)
      .map((domain) => ({
        id: domain.id,
        name: nameOf(domain),
        status: stateOf(domain.status).word,
        redirectTo: domain.redirect_to ?? undefined,
      })),
    uses: map.links
      .filter((link) => link.from === service.id)
      .flatMap((link) => other(link.to, service, link.env_vars)),
    usedBy: map.links
      .filter((link) => link.to === service.id)
      .flatMap((link) => other(link.from, service, link.env_vars)),
  })
  return map.environments.map(({ id, name }) => ({
    id,
    name,
    items: map.services.filter((service) => service.environment_id === id).map(item),
  }))
}

/** Keeps what has the text in it, and what is connected to that. */
export function filter(items: Item[], text: string): Item[] {
  const wanted = text.trim().toLowerCase()
  if (!wanted) return items
  const kept = new Set<string>()
  for (const item of items) {
    const words = [item.name, item.what, ...item.domains.map((domain) => domain.name)]
    if (!words.some((word) => word.toLowerCase().includes(wanted))) continue
    for (const { id } of [item, ...item.uses, ...item.usedBy]) kept.add(id)
  }
  return items.filter((item) => kept.has(item.id))
}
