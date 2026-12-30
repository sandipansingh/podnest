import { api } from '../../api/client'
import { isRunning } from './words'

/** While something moves, and otherwise. The API has no live list of deploys. */
const SOON = 2_000
const LATER = 15_000
const PAGE = 30

export const useDeploys = (serviceId?: string) =>
  api.useInfiniteQuery(
    'get',
    '/deploys',
    { params: { query: { limit: PAGE, ...(serviceId && { service_id: serviceId }) } } },
    {
      pageParamName: 'after',
      // `undefined` would be sent as `after=0`, which finds nothing.
      initialPageParam: null,
      getNextPageParam: (last: { next?: string | null }) => last.next ?? undefined,
      refetchInterval: ({ state }) =>
        state.data?.pages.some(({ items }) => items.some(isRunning)) ? SOON : LATER,
    },
  )

export const useDeploy = (id: string, hurry: boolean) =>
  api.useQuery(
    'get',
    '/deploys/{id}',
    { params: { path: { id } } },
    {
      refetchInterval: ({ state }) =>
        hurry || (state.data && isRunning(state.data)) ? SOON : LATER,
    },
  )

export const useService = (id: string | undefined, hurry = false) =>
  api.useQuery(
    'get',
    '/services/{id}',
    { params: { path: { id: id ?? '' } } },
    { enabled: Boolean(id), refetchInterval: hurry ? SOON : false },
  )
