import type { components } from '../../api/schema'
import type { Look } from '../../ui/Status'
import { isStar } from './host'

export type Domain = components['schemas']['Domain']
export type DomainDns = components['schemas']['DomainDns']
export type EditDomain = components['schemas']['EditDomain']

/** Where a new domain is on its way to being live. */
export type Step = 'dns' | 'certificate' | 'done' | 'failed' | 'unknown'
export type State = { word: string; step: Step; look: Look }

const states: Record<string, State> = {
  waiting_for_dns: { word: 'Waiting for DNS', step: 'dns', look: 'building' },
  waiting_for_certificate: {
    word: 'Getting a certificate',
    step: 'certificate',
    look: 'building',
  },
  live: { word: 'Live', step: 'done', look: 'live' },
  failed: { word: 'Failed', step: 'failed', look: 'failed' },
}

export const stateOf = (status: string): State =>
  (Object.hasOwn(states, status) ? states[status] : undefined) ?? {
    word: status.replaceAll('_', ' '),
    step: 'unknown',
    look: 'asleep',
  }

const dnsStates: Record<string, { word: string; look: Look }> = {
  working: { word: 'Working', look: 'building' },
  failed: { word: 'Failed', look: 'failed' },
  made: { word: 'Created', look: 'live' },
}

/** Without a word while nothing has happened yet at the DNS account. */
export const dnsStateOf = (state: string): { word?: string; look: Look } =>
  (Object.hasOwn(dnsStates, state) ? dnsStates[state] : undefined) ?? { look: 'asleep' }

/** The DNS account that already has this record from Podnest, so that nobody adds it by hand. */
export const madeAt = (
  { dns_account }: Pick<Domain, 'dns_account'>,
  record: string | null | undefined,
): string | undefined =>
  record && dns_account?.made.includes(record) ? dns_account.account : undefined

/** Where visitors open it. A star stands for many names, so it has no address of its own. */
export const addressOf = ({ host, path }: Domain): string | undefined =>
  isStar(host) ? undefined : `https://${host}${path}`

/** Who looks after the certificate, or what it waits for. */
export function certificateOf(domain: Domain, tunnel: boolean): string {
  if (tunnel) return 'From Cloudflare'
  if (domain.certificate_id) return 'Your own'
  if (['no_account', 'possible'].includes(domain.star_certificate?.state ?? '')) {
    return 'Needs a DNS account'
  }
  const { step } = stateOf(domain.status)
  if (step === 'done') return 'Renews by itself'
  return step === 'certificate' ? 'On its way' : 'Not yet'
}

/** What is wrong, for a place that already says the name of the domain. */
export function problemOf({ host, problem }: Domain): string | undefined {
  if (!problem?.startsWith(`${host} `)) return problem ?? undefined
  const rest = problem.slice(host.length + 1)
  return rest.charAt(0).toUpperCase() + rest.slice(1)
}

/** Where visitors end up, when it is not simply the whole app. */
export function detailsOf({ redirect_to, path, port, headers, plain_http }: Domain): string[] {
  const extra = Object.keys(headers ?? {}).length
  return [
    redirect_to && `Leads visitors to ${redirect_to}`,
    path !== '/' && `Only ${path}`,
    !redirect_to && port && `Port ${port}`,
    extra > 0 && `${extra} ${extra === 1 ? 'header' : 'headers'}`,
    plain_http && 'Also without HTTPS',
  ].filter((part) => typeof part === 'string')
}

export type DnsRecord = { type: string; name: string; value: string }

/** The server writes a record as `A shop.com 203.0.113.7`. */
export function readRecord(text: string | null | undefined): DnsRecord | undefined {
  const [type, name, value, ...rest] = (text ?? '').trim().split(/\s+/)
  if (!type || !name || !value || rest.length > 0) return undefined
  return /^(A|AAAA|CNAME|TXT)$/.test(type) ? { type, name, value } : undefined
}

type Headers = Record<string, string>
type ReadHeaders =
  { headers: Headers; problem?: undefined } | { headers?: undefined; problem: string }

export const writeHeaders = (headers: unknown): string =>
  Object.entries((headers ?? {}) as Headers)
    .map(([name, value]) => `${name}: ${value}`)
    .join('\n')

/** One `Name: value` on each line. */
export function readHeaders(text: string): ReadHeaders {
  const headers: Headers = {}
  const seen = new Set<string>()
  for (const [index, line] of text.split('\n').entries()) {
    if (line.trim() === '') continue
    const at = line.indexOf(':')
    const name = line.slice(0, at).trim()
    const value = line.slice(at + 1).trim()
    if (at < 1 || value === '' || !/^[\w!#$%&'*+.^`|~-]+$/.test(name)) {
      return { problem: `Line ${index + 1} must look like this: X-Frame-Options: DENY` }
    }
    if (seen.has(name.toLowerCase())) {
      return { problem: `Line ${index + 1} sets ${name} a second time.` }
    }
    seen.add(name.toLowerCase())
    headers[name] = value
  }
  return { headers }
}

export type Wanted = {
  path: string
  port: string
  redirect_to: string
  headers: Headers
  plain_http: boolean
}

/** Only what is different from now. `null` empties a field. */
export function changesOf(now: Domain, wanted: Wanted): EditDomain {
  const changes: EditDomain = {}
  const path = wanted.path.trim() || '/'
  const port = wanted.port.trim() === '' ? null : Number(wanted.port)
  const redirect = wanted.redirect_to || null
  if (path !== now.path) changes.path = path
  if (port !== (now.port ?? null)) changes.port = port
  if (redirect !== (now.redirect_to ?? null)) changes.redirect_to = redirect
  if (writeHeaders(wanted.headers) !== writeHeaders(now.headers)) changes.headers = wanted.headers
  if (wanted.plain_http !== now.plain_http) changes.plain_http = wanted.plain_http
  return changes
}
