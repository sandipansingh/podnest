import { useInfiniteQuery, useQuery, useQueryClient } from '@tanstack/react-query'
import { useCan } from '../../api/access'
import { api, client, codeOf } from '../../api/client'
import type { Backup, BackupPlan, BackupStore, Provider, Service } from '../../api/schema'
import { isFile } from '../databases/data'
import { readAll } from '../projects/data'
import { hasOpenWork } from './words'

/** A plan makes and removes backups by itself, also while somebody looks at the page. */
const NOW_AND_THEN = 30_000

const pageOf = (after?: string) => ({ params: { query: { limit: 100, after } } })

// `client` throws an `ApiError` for every failed request, so an answer always has its data.
const sure = <T>({ data }: { data?: T }) => data as NonNullable<T>

// The keys start like those of `api.useQuery`, so that a change refreshes both.
export const useStores = () =>
  useQuery<BackupStore[]>({
    queryKey: ['get', '/backup-stores', 'all'],
    queryFn: () => readAll(async (at) => sure(await client.GET('/backup-stores', pageOf(at)))),
  })

/** The chosen place, or else the first one that works. */
export const storeFor = <T extends Pick<BackupStore, 'id' | 'problem'>>(
  stores: T[],
  chosen: string | undefined,
): T | undefined =>
  stores.find(({ id }) => id === chosen) ?? stores.find(({ problem }) => !problem) ?? stores[0]

export const usePlans = () =>
  useQuery<BackupPlan[]>({
    queryKey: ['get', '/backup-plans', 'all'],
    queryFn: () => readAll(async (at) => sure(await client.GET('/backup-plans', pageOf(at)))),
    refetchInterval: NOW_AND_THEN,
  })

export const useStoreKinds = () =>
  useQuery<Provider[]>({
    queryKey: ['get', '/providers', 'backup_stores'],
    queryFn: async () => {
      // It gives everything at once.
      const { items } = sure(await client.GET('/providers'))
      return items
        .filter((provider) => provider.kind === 'backup_stores')
        .toSorted((a, b) => a.name.localeCompare(b.name))
    },
  })

/** Newest first, one page at a time, of one service or of everything. Asks more often while a backup, a check or a restore runs. */
export const useBackups = (service_id?: string) =>
  useInfiniteQuery({
    queryKey: ['get', '/backups', 'pages', service_id],
    queryFn: async ({ pageParam }) =>
      sure(
        await client.GET('/backups', {
          params: { query: { limit: 50, after: pageParam, service_id } },
        }),
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.next ?? undefined,
    refetchInterval: ({ state }) =>
      hasOpenWork(state.data?.pages.flatMap((page) => page.items) ?? []) ? 3_000 : NOW_AND_THEN,
  })

/** What the API calls Podnest's own data. */
export const PODNEST = 'podnest'

/** A service or Podnest itself, and the place where a permission for it is checked. */
export type Source = Pick<Service, 'id' | 'name'> & {
  kind: Service['kind'] | typeof PODNEST
  /** The name with its project. */
  label: string
  team_id: string
  project_id?: string
  environment_id?: string
  /** Of a database. */
  engine?: string | undefined
  /** Only this database inside a project, by its name in the Compose file. */
  part?: string | undefined
}

const isProject = ({ kind }: Pick<Source, 'kind'>) => kind === 'compose' || kind === 'template'

/** One database inside a project, or all of it. */
export const only = (source: Source, part: string | null | undefined): Source =>
  part
    ? { ...source, part, name: `${part} in ${source.name}`, label: `${part} in ${source.label}` }
    : source

/** The databases that a project brings itself, and that can be backed up while it runs. */
export function useDatabases(source: Pick<Source, 'id' | 'kind'> | undefined) {
  const query = api.useQuery(
    'get',
    '/compose/{id}/databases',
    { params: { path: { id: source?.id ?? '' } } },
    { enabled: source !== undefined && isProject(source) },
  )
  return source && isProject(source) ? (query.data?.items ?? []) : []
}

/** Whether a lost server could come back. Only the first team may ask, the others get an error. */
export const useRecovery = () => api.useQuery('get', '/backup-recovery')

/** What can be backed up, by its ID. */
export const useSources = () =>
  useQuery<Map<string, Source>>({
    queryKey: ['get', '/services', 'sources'],
    queryFn: async () => {
      const [services, projects] = await Promise.all([
        readAll(async (at) => sure(await client.GET('/services', pageOf(at)))),
        readAll(async (at) => sure(await client.GET('/projects', pageOf(at)))),
      ])
      return new Map(
        services
          .map(({ id, name, kind, project_id, environment_id, database }): Source => {
            const project = projects.find((one) => one.id === project_id)
            return {
              id,
              name,
              kind,
              label: project ? `${name} (${project.name})` : name,
              team_id: project?.team_id ?? '',
              project_id,
              environment_id,
              engine: database?.engine,
            }
          })
          .toSorted((a, b) => a.label.localeCompare(b.label))
          .map((source) => [source.id, source]),
      )
    },
  })

/** Podnest's own data belongs to the first team, which is the oldest one. */
export const podnestOf = (teams: { id: string }[]): Source => ({
  id: PODNEST,
  kind: PODNEST,
  name: 'Podnest itself',
  label: 'Podnest itself',
  team_id: teams.map(({ id }) => id).toSorted()[0] ?? '',
})

export function useRefresh() {
  const queries = useQueryClient()
  return (path: '/backups' | '/backup-plans' | '/backup-stores') =>
    Promise.all(
      [path, '/backup-recovery'].map((one) =>
        queries.invalidateQueries({ queryKey: ['get', one] }),
      ),
    )
}

/** Whether its backup holds files: all volumes of an app, a Compose project or a one-click service. */
export const hasFiles = ({ kind, part }: Pick<Source, 'kind' | 'part'>) =>
  kind !== 'database' && kind !== PODNEST && !part

/** A database that is only a file cannot be copied yet. */
const canBeCopied = ({ engine }: Source) => !isFile(engine ?? '')

type Can = ReturnType<typeof useCan>
/** Of a service that is gone only the team is known. */
type At = Source | { team_id: string }

/** Whether someone may make or plan backups of it. That takes what has files offline. */
export const mayPlan = (can: Can, action: 'create' | 'update', at: At) =>
  can(`backups.${action}`, at) && (!('kind' in at && hasFiles(at)) || can('services.restart', at))

/**
 * Whether data may go from here into something else, or the other way. It changes what is there, and
 * can be read there. What a service was that is gone is not known, so it needs both rights.
 */
export function mayMove(can: Can, at: At) {
  const needs =
    'kind' in at
      ? [at.kind === 'database' ? 'databases.update' : 'services.update']
      : ['services.update', 'databases.update']
  return ['backups.restore', ...needs].every((permission) => can(permission, at))
}

/**
 * Whether someone may have the data as a file, which is not encrypted any more. They could read it
 * anyway: with the password of the database, or in the files of the volumes.
 */
export function mayDownload(can: Can, at: At) {
  const needs =
    'kind' in at
      ? [at.kind === 'database' ? 'databases.update' : 'volumes.update']
      : ['databases.update', 'volumes.update']
  return ['backups.restore', ...needs].every((permission) => can(permission, at))
}

/** Whether someone may make a backup out of a file from somewhere else. */
export const mayLoad = (can: Can, at: Source) =>
  (at.part ? isProject(at) : at.kind === 'database') &&
  canBeCopied(at) &&
  can('backups.create', at) &&
  can(at.part ? 'services.update' : 'databases.update', at)

/** What someone may back up. Only the server knows which apps have volumes, see `useAdvice`. */
export function useMayCreate(sources: Map<string, Source> | undefined): Source[] {
  const can = useCan()
  const teams = api.useQuery('get', '/me').data?.teams ?? []
  const first = useRecovery().data !== undefined
  const services = [...(sources?.values() ?? [])].filter(canBeCopied)
  return [...services, ...(first ? [podnestOf(teams)] : [])].filter((source) =>
    mayPlan(can, 'create', source),
  )
}

/** What the server says about a backup before it is made: when to choose a quiet hour, for example. */
export function useAdvice(source: Source | undefined, store_id: string | undefined) {
  const query = api.useQuery(
    'post',
    '/backups',
    {
      params: { query: { plan: true } },
      body: {
        service_id: source?.id ?? '',
        store_id: store_id ?? '',
        ...(source?.part && { part: source.part }),
      },
    },
    { enabled: source !== undefined && store_id !== undefined, retry: false },
  )
  const { data, error, isFetching } = query
  return {
    warnings: data && 'change' in data ? data.change.warnings : [],
    error,
    isFetching,
    /** It has no volumes, so also a plan could never make a backup. */
    nothing: source !== undefined && hasFiles(source) && codeOf(error) === 'conflict',
  }
}

/** Where the data of a backup may go: into the same kind, in the same team. */
export function targetsOf(
  sources: Map<string, Source>,
  from: Source | undefined,
  team_id: string,
  part?: string | null,
): Source[] {
  return [...sources.values()].filter(
    (one) =>
      one.team_id === team_id &&
      one.id !== from?.id &&
      canBeCopied(one) &&
      (!part || isProject(one)) &&
      // What a removed service was is not known here. The server tries the backup first.
      (!from || (hasFiles(from) ? hasFiles(one) : one.engine === from.engine)),
  )
}

/** How to call what a plan is for. */
export function sourceName(
  { service_id, part }: Pick<BackupPlan, 'service_id' | 'part'>,
  sources: Map<string, Source>,
) {
  if (!service_id) return 'Podnest itself'
  const source = sources.get(service_id)
  return source ? only(source, part).label : 'Something that was deleted'
}

/** A backup stays when what it was made from is deleted. */
export function backupName(
  {
    service_id,
    made_from,
    of_podnest,
    part,
  }: Pick<Backup, 'service_id' | 'made_from' | 'of_podnest' | 'part'>,
  sources: Map<string, Source>,
) {
  if (of_podnest) return 'Podnest itself'
  const source = service_id ? sources.get(service_id) : undefined
  if (source) return only(source, part).label
  const from = part && made_from ? `${part} in ${made_from}` : made_from
  return from ? `${from} (deleted)` : 'Something that was deleted'
}
