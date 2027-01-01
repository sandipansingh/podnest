import type { Domain, Service } from '../../api/schema'
import { reachOf } from './Reach'

/**
 * Where visitors find an app: its oldest own domain that works, or else the address every app has.
 * The app gets the same one as `PODNEST_URL`.
 */
export function addressOf(
  app: Pick<Service, 'kind' | 'settings' | 'url'>,
  domains: Domain[] | undefined,
): string | null {
  if (reachOf(app) !== 'public') return null
  const own = domains?.find(
    ({ host, path, redirect_to, status }) =>
      status === 'live' && !redirect_to && path === '/' && !host.startsWith('*.'),
  )
  return own ? `https://${own.host}` : (app.url ?? null)
}
