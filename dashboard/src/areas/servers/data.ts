import { useInfiniteQuery, useQuery, useQueryClient } from '@tanstack/react-query'
import { api, client } from '../../api/client'
import type { Alert } from '../../api/schema'
import { screenOf } from '../map/facts'
import { readAll, useProjects } from '../projects/data'

/** Every server the person can use. The key starts like that of `api.useQuery`. */
export const useServers = () =>
  useQuery({
    queryKey: ['get', '/servers', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/servers', { params: { query: { limit: 100, after } } })
        return data!
      }),
    refetchInterval: 15_000,
  })

export const useServer = (id: string) =>
  api.useQuery(
    'get',
    '/servers/{id}',
    { params: { path: { id } } },
    {
      refetchInterval: ({ state }) => (state.data?.checking ? 2_000 : 15_000),
    },
  )

/** The newest samples first. Engine measures once a minute, if that is switched on. */
export const useUsage = (id: string, limit: number, enabled = true) =>
  api.useQuery(
    'get',
    '/servers/{id}/usage',
    { params: { path: { id }, query: { limit } } },
    { refetchInterval: 60_000, enabled },
  )

/** What each service on a server uses now, the one with the most memory first. */
export const useHeaviest = (id: string) =>
  api.useQuery(
    'get',
    '/servers/{id}/heaviest',
    { params: { path: { id } } },
    { refetchInterval: 60_000 },
  )

/** Reads again what is known about servers. */
export function useRefreshServers() {
  const queries = useQueryClient()
  return () =>
    Promise.all([
      queries.invalidateQueries({ queryKey: ['get', '/servers'] }),
      queries.invalidateQueries({ queryKey: ['get', '/servers/{id}'] }),
    ])
}

/** Newest first, one page at a time. */
export const useAlerts = (state: Alert['state']) =>
  useInfiniteQuery({
    queryKey: ['get', '/alerts', state],
    queryFn: async ({ pageParam }) => {
      const query = { state, limit: 50, after: pageParam }
      const { data } = await client.GET('/alerts', { params: { query } })
      return data!
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (page) => page.next ?? undefined,
    refetchInterval: 15_000,
  })

/** What an alert can be about. Two projects can have an app with the same name. */
export type Subject = { name: string; to: string; project?: string }

/** The name and page of each server and service that an alert can be about. */
export function useSubjects(): Map<string, Subject> {
  const servers = useServers()
  const projects = useProjects()
  const services = useQuery({
    queryKey: ['get', '/services', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/services', { params: { query: { limit: 100, after } } })
        return data!
      }),
  })
  return new Map<string, Subject>([
    ...(servers.data ?? []).map(({ id, name }) => [id, { name, to: `/servers/${id}` }] as const),
    ...(services.data ?? []).map((service) => {
      const { id, name, project_id } = service
      const to = screenOf(project_id, service) ?? `/projects/${project_id}`
      return [
        id,
        { name, to, project: projects.data?.find((one) => one.id === project_id)?.name },
      ] as const
    }),
  ])
}

export const useAlertPlaces = () =>
  useQuery({
    queryKey: ['get', '/notification-targets', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit: 100, after }
        const { data } = await client.GET('/notification-targets', { params: { query } })
        return data!
      }),
  })

/** Every kind of place that messages can go to, by name. */
export const useNotifiers = () =>
  api.useQuery(
    'get',
    '/providers',
    {},
    {
      select: ({ items }) =>
        items
          .filter((provider) => provider.kind === 'notifications')
          .toSorted((a, b) => a.name.localeCompare(b.name)),
    },
  )

/** Orders a look at a server. Podnest signs in, and installs Docker if it is missing. */
export function useCheck(id: string) {
  const refresh = useRefreshServers()
  const { mutate, isPending, error } = api.useMutation('post', '/servers/{id}/check', {
    onSuccess: refresh,
  })
  return { run: () => mutate({ params: { path: { id } } }), isPending, error }
}
