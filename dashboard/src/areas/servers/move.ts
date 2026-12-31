import type { Server } from '../../api/schema'

/** Where a service of this team could go. */
export const targetsFor = (servers: Server[], server_id: string, team_id: string) =>
  servers.filter((one) => one.id !== server_id && (!one.team_id || one.team_id === team_id))

/** Podnest's own server is `ok` until it was looked at for the first time. */
export const canTake = ({ status }: Server) => status === 'online' || status === 'ok'

/** Podnest's own server is called "This server", which reads oddly inside a sentence. */
export const inSentence = (name: string) => (name === 'This server' ? 'this server' : name)
