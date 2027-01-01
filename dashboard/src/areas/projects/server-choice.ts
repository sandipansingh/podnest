import type { Server } from '../../api/schema'
import { stateOf } from '../servers/server'

export type Choice = { id: string; label: string; own: boolean; off: boolean }

/**
 * Where something new of this team can run. Podnest's own server is the default, so it is first. With
 * "Runs apps" taken away from it, the next one is.
 */
export function choicesFor(servers: Server[], teamId: string): Choice[] {
  return servers
    .filter(({ team_id, roles }) => (!team_id || team_id === teamId) && roles.includes('run'))
    .map(({ id, name, kind, status }) => {
      const { word } = stateOf(status)
      const off = word !== 'Online'
      return {
        id,
        label: off ? `${name} (${word.toLowerCase()})` : name,
        own: kind === 'local',
        off,
      }
    })
    .toSorted((a, b) => Number(b.own) - Number(a.own))
}
