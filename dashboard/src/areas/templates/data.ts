import { useMutation, useQuery } from '@tanstack/react-query'
import { useEffect } from 'react'
import { allows } from '../../api/access'
import { api, client } from '../../api/client'
import type { Deploy, TemplateDetails } from '../../api/schema'
import { readAll } from '../projects/data'
import { isOwn, stateOf } from './words'

/** Podnest's own list only changes with a new Podnest. A team's template changes at any time. */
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
  api.useQuery(
    'get',
    '/templates/{slug}',
    { params: { path: { slug } } },
    { staleTime: isOwn(slug) ? 0 : staleTime },
  )

/** Whether the server has enough memory free right now. Without a measured need nobody asks. */
export const useMemoryCheck = (template: TemplateDetails, server_id: string | undefined) =>
  api.useQuery(
    'get',
    '/templates/{slug}/memory',
    { params: { path: { slug: template.slug }, query: { server_id } } },
    { enabled: Boolean(template.uses_mb && server_id), staleTime: 0 },
  )

/** What the person's teams saved themselves. */
export const useOwnTemplates = () => api.useQuery('get', '/team-templates')

/** The teams in which this person may save templates, each once. */
export function useTeamsForTemplates() {
  const roles = api.useQuery('get', '/me').data?.teams ?? []
  const names = new Map(roles.map(({ id, name }) => [id, name]))
  return [...names]
    .filter(([team_id]) => allows(roles, 'services.update', { team_id }))
    .map(([id, name]) => ({ id, name }))
}

/** Asks what the next version of an installed service brings. */
export const useUpdatePlan = (id: string) =>
  useMutation({
    mutationFn: async () => {
      const { data } = await client.POST('/services/{id}/update', {
        params: { path: { id }, query: { plan: true } },
      })
      if (!data || !('change' in data)) throw new Error('Podnest did not say what it brings.')
      return {
        ...(data.change.after as {
          /** Only for a team's own template. */
          images?: Record<string, string>
          open_ports?: boolean
          total_memory_mb?: number | null
          too_little_memory?: boolean
        }),
        memory_before: (data.change.before as { total_memory_mb?: number | null }).total_memory_mb,
      }
    },
  })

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
  const deploy = newest.data?.items[0]
  const service = api.useQuery(
    'get',
    '/services/{id}',
    { params: { path: { id } } },
    {
      refetchInterval: ({ state }) =>
        state.data && stateOf(state.data, deploy).busy ? 2_000 : 5_000,
    },
  )
  // Both belong together: a deploy that just failed is followed by going back.
  const { refetch } = service
  const step = deploy && `${deploy.id} ${deploy.state}`
  useEffect(() => {
    if (step) void refetch()
  }, [step, refetch])
  return { service, newest: deploy }
}
