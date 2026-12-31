import { api } from '../../api/client'
import type { components } from '../../api/schema'

export type Tunnel = components['schemas']['Tunnel']

/** The server Podnest runs on. For now, only this one can have a tunnel. */
export const LOCAL_SERVER = 'srv_local'

/** Where a tunnel made by hand has to send its visitors, inside the server. */
export const ORIGIN = 'http://podnest-caddy:80'

/** The tunnel that an app on this server is reached through. Nothing if there is none. */
export function useTunnel(serverId: string): Tunnel | undefined {
  const tunnel = api.useQuery(
    'get',
    '/servers/{id}/tunnel',
    { params: { path: { id: LOCAL_SERVER } } },
    { enabled: serverId === LOCAL_SERVER },
  )
  return serverId === LOCAL_SERVER && tunnel.data?.on ? tunnel.data : undefined
}
