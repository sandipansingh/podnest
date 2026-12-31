import { useQuery, useQueryClient } from '@tanstack/react-query'
import { api, client } from '../../api/client'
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
