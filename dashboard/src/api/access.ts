import { api } from './client'
import type { MyTeam } from './schema'

/** One role of the person. `id` is the team. */
export type Role = MyTeam

/** What something belongs to. Leave out what it is not in, such as the environment of a project. */
export type Place = {
  team_id: string
  project_id?: string | null
  environment_id?: string | null
}

/**
 * The same rules as `Access::allows` on the server, which always has the last word. Without a place,
 * it is about the whole install, such as its servers.
 */
export function allows(roles: Role[], permission: string, place?: Place): boolean {
  const covers = (limit: string | null | undefined, id: string | null | undefined) =>
    !limit || limit === id
  return roles.some(
    (role) =>
      (!place || role.id === place.team_id) &&
      covers(role.project_id, place?.project_id) &&
      covers(role.environment_id, place?.environment_id) &&
      role.permissions.some((given) => gives(given, permission)),
  )
}

/** Whether somebody has the right anywhere, also in only one project. */
export const allowsSomewhere = (roles: Role[], permission: string): boolean =>
  roles.some((role) => role.permissions.some((given) => gives(given, permission)))

/** `BY_NAME` of the server. `servers.*` is not enough for these. */
export const BY_NAME = ['servers.database_addresses', 'servers.host_network']

function gives(given: string, wanted: string): boolean {
  if (given === '*' || given === '*.*' || given === wanted) return true
  if (BY_NAME.includes(wanted)) return false
  const [thing, verb] = given.split('.')
  const [wantedThing, wantedVerb] = wanted.split('.')
  return (thing === '*' || thing === wantedThing) && (verb === '*' || verb === wantedVerb)
}

/**
 * Hides or disables what someone may not do:
 * `const can = useCan()` and `can('services.delete', { team_id, project_id, environment_id })`.
 */
export function useCan() {
  const me = api.useQuery('get', '/me')
  const roles = me.data?.teams ?? []
  return (permission: string, place?: Place) => allows(roles, permission, place)
}
