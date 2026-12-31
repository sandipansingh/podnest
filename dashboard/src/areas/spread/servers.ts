import type { Server, ServiceServer } from '../../api/schema'
import type { Look } from '../../ui/Status'
import { stateOf } from '../servers/server'

type State = { word: string; look: Look }

const COPY: Record<string, State> = {
  starting: { word: 'Starting', look: 'building' },
  running: { word: 'Running', look: 'live' },
  away: { word: 'Away', look: 'asleep' },
  failed: { word: 'Not working', look: 'failed' },
  stopped: { word: 'Stopped', look: 'asleep' },
}

/** The state of a copy. The app's own server says how the server is. */
export function stateOn(at: ServiceServer, servers: Server[]): State | undefined {
  if (!at.own) return COPY[at.state ?? 'starting'] ?? COPY.starting
  const server = servers.find(({ id }) => id === at.server_id)
  return server && stateOf(server.status)
}

/** The servers that can get a copy. Podnest's own server can only be the main one. */
export const canAdd = (servers: Server[], on: ServiceServer[]) =>
  servers.filter(
    (server) =>
      server.kind !== 'local' &&
      server.status === 'online' &&
      !on.some(({ server_id }) => server_id === server.id),
  )

/** What the API wants: the copies, without the app's own server. */
export const copies = (on: ServiceServer[]) =>
  on.filter(({ own }) => !own).map(({ server_id }) => server_id)
