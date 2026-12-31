import { useQuery, useQueryClient } from '@tanstack/react-query'
import { api, client } from '../../api/client'
import { readAll } from '../projects/data'

/** The newest first. Those that ended stay for a day. */
export const useSandboxes = () =>
  useQuery({
    queryKey: ['get', '/sandboxes', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/sandboxes', {
          params: { query: { limit: 100, after } },
        })
        return data!
      }),
    refetchInterval: ({ state }) => (state.data?.some(moves) ? 1_500 : 10_000),
  })

/** It changes by itself in a moment. */
export const moves = ({ state }: { state: string }) => state === 'waiting' || state === 'ending'

/** Only the first team may read them. The others get an error, which nobody needs to see. */
export const useSandboxSettings = () =>
  api.useQuery('get', '/sandbox-settings', {}, { retry: false })

export function useRefreshSandboxes() {
  const queries = useQueryClient()
  return () =>
    queries.invalidateQueries({
      predicate: ({ queryKey }) => /^\/sandbox/.test(String(queryKey[1])),
    })
}
