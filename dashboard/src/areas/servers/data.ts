import { useInfiniteQuery, useQuery, useQueryClient } from '@tanstack/react-query'
import { api, client } from '../../api/client'
import type { Alert } from '../../api/schema'
import { readAll } from '../projects/data'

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

/** The name and page of each server and service that an alert can be about. */
export function useSubjects(): Map<string, { name: string; to: string }> {
  const servers = useServers()
  const services = useQuery({
    queryKey: ['get', '/services', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/services', { params: { query: { limit: 100, after } } })
        return data!
      }),
  })
  return new Map<string, { name: string; to: string }>([
    ...(servers.data ?? []).map(({ id, name }) => [id, { name, to: `/servers/${id}` }] as const),
    ...(services.data ?? []).map(
      ({ id, name, project_id }) =>
        [id, { name, to: `/projects/${project_id}/apps/${id}` }] as const,
    ),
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
