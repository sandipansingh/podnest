import type { Server } from '../../api/schema'
import { useServers } from '../servers/data'

/** The server something runs on, or nothing if there is no other one that this person sees. */
export const serverOf = (all: Server[] | undefined, id: string) =>
  all && all.length > 1 ? all.find((one) => one.id === id) : undefined

/** For a line "Server" on the page of an app, a Compose project or a database. */
export const useRunsOn = (server_id: string) => serverOf(useServers().data, server_id)
