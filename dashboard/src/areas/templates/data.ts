import { useQuery } from '@tanstack/react-query'
import { api, client } from '../../api/client'
import type { Deploy } from '../../api/schema'
import { readAll } from '../projects/data'

/** The list only changes with a new Podnest. */
const staleTime = 10 * 60_000

export const useTemplates = () =>
  useQuery({
    queryKey: ['get', '/templates', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/templates', {
          params: { query: { limit: 100, after } },
        })
        return data!
      }),
    staleTime,
  })

export const useTemplate = (slug: string) =>
  api.useQuery('get', '/templates/{slug}', { params: { path: { slug } } }, { staleTime })

const isRunning = ({ state }: Deploy) =>
  ['queued', 'building', 'starting', 'checking'].includes(state)

/** The service and its newest deploy, read often while something moves. */
export function useInstalled(id: string) {
  const newest = api.useQuery(
    'get',
    '/deploys',
    { params: { query: { service_id: id, limit: 1 } } },
    {
      refetchInterval: ({ state }) => {
        const deploy = state.data?.items[0]
        return deploy && isRunning(deploy) ? 2_000 : 5_000
      },
    },
  )
  const service = api.useQuery(
    'get',
    '/services/{id}',
    { params: { path: { id } } },
    { refetchInterval: 5_000 },
  )
  return { service, newest: newest.data?.items[0] }
}
