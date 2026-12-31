import { useInfiniteQuery, useQuery, useQueryClient } from '@tanstack/react-query'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { Backup, BackupPlan, BackupStore, Provider, Service } from '../../api/schema'
import { isFile } from '../databases/data'
import { readAll } from '../projects/data'
import { hasOpenWork } from './words'

const pageOf = (after?: string) => ({ params: { query: { limit: 100, after } } })

// `client` throws an `ApiError` for every failed request, so an answer always has its data.
const sure = <T>({ data }: { data?: T }) => data as NonNullable<T>

// The keys start like those of `api.useQuery`, so that a change refreshes both.
export const useStores = () =>
  useQuery<BackupStore[]>({
    queryKey: ['get', '/backup-stores', 'all'],
    queryFn: () => readAll(async (at) => sure(await client.GET('/backup-stores', pageOf(at)))),
  })

export const usePlans = () =>
  useQuery<BackupPlan[]>({
    queryKey: ['get', '/backup-plans', 'all'],
    queryFn: () => readAll(async (at) => sure(await client.GET('/backup-plans', pageOf(at)))),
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

/** Newest first, one page at a time, of one service or of everything. Asks again while a backup, a check or a restore runs. */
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
      hasOpenWork(state.data?.pages.flatMap((page) => page.items) ?? []) ? 3_000 : false,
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

/** What someone may back up: databases that run as a server, and Podnest itself. */
export function useMayCreate(sources: Map<string, Source> | undefined): Source[] {
  const can = useCan()
  const teams = api.useQuery('get', '/me').data?.teams ?? []
  const first = useRecovery().data !== undefined
  const services = [...(sources?.values() ?? [])].filter(
    ({ kind, engine }) => kind === 'database' && !isFile(engine ?? ''),
  )
  return [...services, ...(first ? [podnestOf(teams)] : [])].filter((source) =>
    can('backups.create', source),
  )
}

/** How to call what a plan is for. */
export function sourceName(id: string | null | undefined, sources: Map<string, Source>) {
  if (!id) return 'Podnest itself'
  return sources.get(id)?.label ?? 'Something that was deleted'
}

/** A backup stays when what it was made from is deleted. */
export function backupName(
  { service_id, made_from, of_podnest }: Pick<Backup, 'service_id' | 'made_from' | 'of_podnest'>,
  sources: Map<string, Source>,
) {
  if (of_podnest) return 'Podnest itself'
  const source = service_id ? sources.get(service_id) : undefined
  return source?.label ?? (made_from ? `${made_from} (deleted)` : 'Something that was deleted')
}
