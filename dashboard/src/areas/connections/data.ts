import { useQuery } from '@tanstack/react-query'
import { api, client } from '../../api/client'
import { readAll } from '../projects/data'

/** Every connection the person may see. The key starts like the one of `api.useQuery`. */
export const useConnections = () =>
  useQuery({
    queryKey: ['get', '/connections', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const { data } = await client.GET('/connections', {
          params: { query: { limit: 100, after } },
        })
        return data!
      }),
  })

export type Team = { id: string; name: string }

/** The teams of the person. They can have several roles in one team. */
export function useTeams(): Team[] {
  const roles = api.useQuery('get', '/me').data?.teams ?? []
  const names = new Map(roles.map((role) => [role.id, role.name]))
  return [...names].map(([id, name]) => ({ id, name }))
}
