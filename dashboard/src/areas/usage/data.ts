import { keepPreviousData } from '@tanstack/react-query'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { UsageHistory } from '../../api/schema'
import { offerUndo } from '../../ui/changes'
import { useRefresh } from '../projects/data'
import type { Hours } from './usage'

/**
 * A new number comes every minute, but a long chart hardly changes by it. Who waits for the first
 * one sees it soon.
 */
const often = (hours: Hours) => ({
  refetchInterval: ({ state }: { state: { data?: UsageHistory } }) =>
    state.data?.on && state.data.items.length === 0 ? 15_000 : hours === 1 ? 60_000 : 5 * 60_000,
  placeholderData: keepPreviousData,
})

export const useServiceHistory = (id: string, hours: Hours) =>
  api.useQuery(
    'get',
    '/services/{id}/usage/history',
    { params: { path: { id }, query: { hours } } },
    often(hours),
  )

export const useServerHistory = (id: string, hours: Hours) =>
  api.useQuery(
    'get',
    '/servers/{id}/usage/history',
    { params: { path: { id }, query: { hours } } },
    often(hours),
  )

/** The switch for measuring, which is off at first. `undefined` for people who may not use it. */
export function useSwitchOn() {
  const may = useCan()('settings.update')
  const refresh = useRefresh()
  const change = api.useMutation('patch', '/settings', {
    onSuccess: async (answer) => {
      offerUndo('Site checks and usage were switched on.', answer)
      await refresh()
    },
  })
  if (!may) return undefined
  const run = () => change.mutate({ body: { values: { 'monitoring.enabled': true } } })
  return { run, busy: change.isPending, error: change.error }
}
