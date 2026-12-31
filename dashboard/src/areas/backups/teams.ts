import { api } from '../../api/client'

/** Teams of the person. `/me` has one entry for each role, so a team can be in it twice. */
export function useTeams() {
  const me = api.useQuery('get', '/me')
  return [...new Map((me.data?.teams ?? []).map((team) => [team.id, team.name]))].map(
    ([id, name]) => ({ id, name }),
  )
}
