import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { stateOf } from './domain'

/** The domains of one service. Read again until each one is live, so that no reload is needed. */
export const domainsOf = (id: string) =>
  api.queryOptions(
    'get',
    '/services/{id}/domains',
    { params: { path: { id }, query: { limit: 100 } } },
    {
      refetchInterval: ({ state }) =>
        state.data?.items.some(({ status }) => stateOf(status).step !== 'done') ? 10_000 : false,
    },
  )

/** The key of every list of domains. */
export const DOMAINS = { queryKey: ['get', '/services/{id}/domains'] }

/** What a role is limited to. */
export const placeOf = (service: Service, team_id: string) => ({
  team_id,
  project_id: service.project_id,
  environment_id: service.environment_id,
})
