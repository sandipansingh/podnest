import { readHost } from '../domains/host'

/** Every new Podnest has such an address until somebody gives it a domain. */
const isFree = (host: string) => host.endsWith('.sslip.io')

/** What the form starts with: the domains of now, if somebody chose them. */
export const startWith = (host: string | null | undefined) => (host && !isFree(host) ? host : '')

/** `apps.example.com` for `deploy.example.com`, because most people want both next to each other. */
export function appsFor(dashboard: string): string {
  const { host } = readHost(dashboard)
  const labels = host?.split('.') ?? []
  // A dashboard at the domain itself can only have the apps below it.
  const above = labels.length > 2 ? labels.slice(1) : labels
  return above.length > 1 ? `apps.${above.join('.')}` : ''
}

/** A domain as a person types it, also with `*.` for the one of the apps. */
export const readOwn = (text: string) => readHost(text.trim().replace(/^\*\./, ''))
