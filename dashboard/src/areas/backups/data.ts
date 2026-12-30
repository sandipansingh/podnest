import { useInfiniteQuery, useQuery, useQueryClient } from '@tanstack/react-query'
import { api, client } from '../../api/client'
import type { BackupPlan, BackupStore, Provider, Service } from '../../api/schema'
import { hasOpenWork } from './words'

type Page<T> = { items: T[]; next?: string | null }

/** Every item of a list, however many pages it has. */
export async function everyPage<T>(load: (after?: string) => Promise<Page<T>>): Promise<T[]> {
  const items: T[] = []
  let after: string | undefined
  do {
    const page = await load(after)
    items.push(...page.items)
    after = page.next ?? undefined
  } while (after)
  return items
}

const pageOf = (after?: string) => ({ params: { query: { limit: 100, after } } })

// `client` throws an `ApiError` for every failed request, so an answer always has its data.
const sure = <T>({ data }: { data?: T }) => data as NonNullable<T>

// The keys start like those of `api.useQuery`, so that a change refreshes both.
export const useStores = () =>
  useQuery<BackupStore[]>({
    queryKey: ['get', '/backup-stores', 'all'],
    queryFn: () => everyPage(async (at) => sure(await client.GET('/backup-stores', pageOf(at)))),
  })

export const usePlans = () =>
  useQuery<BackupPlan[]>({
    queryKey: ['get', '/backup-plans', 'all'],
    queryFn: () => everyPage(async (at) => sure(await client.GET('/backup-plans', pageOf(at)))),
  })

export const useStoreKinds = () =>
  useQuery<Provider[]>({
    queryKey: ['get', '/providers', 'backup_stores'],
    queryFn: async () => {
      const all = await everyPage(async (at) => sure(await client.GET('/providers', pageOf(at))))
      return all
        .filter((provider) => provider.kind === 'backup_stores')
        .toSorted((a, b) => a.name.localeCompare(b.name))
    },
  })

/** Newest first, one page at a time. Asks again while a backup, a check or a restore runs. */
export const useBackups = () =>
  useInfiniteQuery({
    queryKey: ['get', '/backups', 'pages'],
    queryFn: async ({ pageParam }) =>
      sure(await client.GET('/backups', { params: { query: { limit: 50, after: pageParam } } })),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.next ?? undefined,
    refetchInterval: ({ state }) =>
      hasOpenWork(state.data?.pages.flatMap((page) => page.items) ?? []) ? 3_000 : false,
  })

/** A service, and the place where a permission for it is checked. */
export type Source = Service & { team_id?: string; label: string }

/** What can be backed up, by its ID. */
export const useSources = () =>
  useQuery<Map<string, Source>>({
    queryKey: ['get', '/services', 'sources'],
    queryFn: async () => {
      const [services, projects] = await Promise.all([
        everyPage(async (at) => sure(await client.GET('/services', pageOf(at)))),
        everyPage(async (at) => sure(await client.GET('/projects', pageOf(at)))),
      ])
      return new Map(
        services
          .map((service): Source => {
            const project = projects.find(({ id }) => id === service.project_id)
            const label = project ? `${service.name} (${project.name})` : service.name
            return { ...service, team_id: project?.team_id, label }
          })
          .toSorted((a, b) => a.label.localeCompare(b.label))
          .map((source) => [source.id, source]),
      )
    },
  })

/** Teams of the person. `/me` has one entry for each role, so a team can be in it twice. */
export function useTeams() {
  const me = api.useQuery('get', '/me')
  return [...new Map((me.data?.teams ?? []).map((team) => [team.id, team.name]))].map(
    ([id, name]) => ({ id, name }),
  )
}

export function useRefresh() {
  const queries = useQueryClient()
  return (path: '/backups' | '/backup-plans' | '/backup-stores') =>
    queries.invalidateQueries({ queryKey: ['get', path] })
}

/** How to call what a backup or a plan is for. */
export function sourceName(id: string | null | undefined, sources: Map<string, Source>) {
  if (!id) return 'Podnest itself'
  return sources.get(id)?.label ?? 'Something that was deleted'
}
