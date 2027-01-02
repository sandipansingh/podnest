import { api } from '../../api/client'
import type { Deploy, Service } from '../../api/schema'
import { useServices } from '../projects/data'
import { troubleOf } from '../projects/words'
import type { Look } from '../../ui/Status'
import type { Item } from './facts'

/** What the map route does not say: where the code is, the version, and the last deploys. */
export type More = { service?: Service; deploy?: Deploy }

const RECENT = 100

export function useMore(projectId: string) {
  const services = useServices(projectId).data ?? []
  const recent = api.useQuery(
    'get',
    '/deploys',
    { params: { query: { limit: RECENT } } },
    { refetchInterval: 10_000 },
  )
  const byId = new Map(services.map((service) => [service.id, service]))
  const deploys = (recent.data?.items ?? []).filter((one) => byId.has(one.service_id))
  const of = (id: string): More => {
    const service = byId.get(id)
    const deploy = deploys.find((one) => one.service_id === id)
    return { ...(service && { service }), ...(deploy && { deploy }) }
  }
  return { of, deploys }
}

const DATABASE: Record<string, [string, Look]> = {
  starting: ['Starting', 'building'],
  downloading: ['Downloading', 'building'],
  updating: ['Updating', 'building'],
  running: ['Running', 'live'],
  stopped: ['Stopped', 'asleep'],
  failed: ['Failed', 'failed'],
}

/** An app has a state from its deploys, and a database its own. */
export function stateOf(item: Item, { service }: More): { word: string; look: Look } | undefined {
  if (item.status) return item.status
  const { state } = service?.database ?? {}
  const trouble = service && troubleOf(state !== 'stopped', service)
  if (trouble) return trouble
  const [word, look] = DATABASE[state ?? ''] ?? []
  return word && look ? { word, look } : undefined
}

/** What the picture before the name shows. */
export const markOf = (item: Item, { service }: More) => [
  item.engine,
  ...(service ? marksOf(service) : []),
  item.kind,
]

/** The same for a service alone. */
export const marksOf = ({ database, source, kind }: Service) => [
  database?.engine,
  /^(https?:\/\/)?(www\.)?github\.com\//.test(source?.repo ?? '') ? 'github' : source?.kind,
  kind,
]

/** The second line: the address people open, or else what it is. */
export function lineOf(item: Item, { service }: More) {
  const [first, ...others] = item.domains
  if (first) return others.length > 0 ? `${first.name} +${others.length}` : first.name
  const { database, source } = service ?? {}
  if (database) return `${database.engine_name} ${database.version}`
  return source?.repo ? shortOf(source.repo) : item.what
}

/** `owner/name` is enough for GitHub. */
export const shortOf = (repo: string) => repo.replace(/^https?:\/\/(www\.)?github\.com\//, '')
