import type { components } from '../../api/schema'
import type { ComposeService, Service } from '../../api/schema'
import type { Look } from '../../ui/Status'
import { isStar } from './host'

export type Domain = components['schemas']['Domain']
export type DomainDns = components['schemas']['DomainDns']
export type EditDomain = components['schemas']['EditDomain']
export type Part = components['schemas']['Part']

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
  const needsAccount = ['no_account', 'possible'].includes(domain.star_certificate?.state ?? '')
  if (isStar(domain.host) && needsAccount) {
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
export function detailsOf(domain: Domain): string[] {
  const { redirect_to, path, service, port, headers, parts, plain_http } = domain
  const extra = Object.keys(headers ?? {}).length
  return [
    redirect_to && `Leads visitors to ${redirect_to}`,
    path !== '/' && `Only ${path}`,
    !redirect_to && (service ? nameOf({ service, port }) : port && `Port ${port}`),
    !redirect_to &&
      parts.length > 0 &&
      `Other apps at ${parts.map((part) => part.path).join(', ')}`,
    extra > 0 && `${extra} ${extra === 1 ? 'header' : 'headers'}`,
    plain_http && 'Also without HTTPS',
  ].filter((part) => typeof part === 'string')
}

/** A page of a Compose project that a domain can lead to. */
export type Page = { service: string; port?: number | null }

const nameOf = ({ service, port }: Page) => (port ? `${service}, port ${port}` : service)

export const pagesOf = (parts: ComposeService[]): Page[] =>
  parts.flatMap(({ name, ports = [] }) => ports.map((port) => ({ service: name, port })))

/** Stands for what the settings of the project say. */
export const BY_SETTINGS = ''

/** One choice of a list, as `value` and `name`. */
const choiceOf = (page: Page) => ({
  value: `${page.service}:${page.port ?? ''}`,
  name: nameOf(page),
})

/** The pages to choose from for a domain, and the one it has now. */
export function pageChoices(pages: Page[], now?: Pick<Domain, 'service' | 'port'>) {
  const all = pages.map(choiceOf)
  const { service, port } = now ?? {}
  const own = service ? choiceOf({ service, port }) : undefined
  // A page that is gone stays in the list, so that opening the window changes nothing.
  if (own && !all.some(({ value }) => value === own.value)) all.push(own)
  const usual = port && !own ? `Not chosen (port ${port})` : 'The first page, or as in the settings'
  return { all: [{ value: BY_SETTINGS, name: usual }, ...all], now: own?.value ?? BY_SETTINGS }
}

/** Reads `value` of a choice. */
export function readPage(value: string): { service: string | null; port: number | null } {
  if (value === BY_SETTINGS) return { service: null, port: null }
  const at = value.lastIndexOf(':')
  return { service: value.slice(0, at), port: Number(value.slice(at + 1)) || null }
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
  /** What was chosen from the list of pages. Left out if it is as before. */
  page?: string
  /** Left out if there is no field for it. */
  port?: string
  redirect_to: string
  headers: Headers
  plain_http: boolean
}

/** One line of the list of other apps, as it is typed. */
export type PartLine = { key: number; path: string; app: string; port: string; strip: boolean }

/** What the lines say, or what is wrong with one. A line without a path is left out. */
export function readParts(lines: PartLine[]): { parts: Part[]; problem?: string } {
  const parts: Part[] = []
  for (const { path: typed, app, port: number, strip } of lines) {
    if (typed.trim() === '') continue
    const path = `/${typed.trim().replace(/^\/+|\/+$/g, '')}`
    if (path === '/') return { parts, problem: 'A path looks like /api.' }
    if (!app) return { parts, problem: `Choose the app for ${path}.` }
    if (parts.some((part) => part.path === path)) {
      return { parts, problem: `The path ${path} is there twice.` }
    }
    const port = number.trim() === '' ? null : Number(number)
    parts.push({ path, service_id: app, port, strip })
  }
  return { parts }
}

/** Only what is different from now. `null` empties a field. */
export function changesOf(now: Domain, wanted: Wanted): EditDomain {
  const changes: EditDomain = {}
  const path = wanted.path.trim() || '/'
  const redirect = wanted.redirect_to || null
  if (path !== now.path) changes.path = path
  if (wanted.page !== undefined) {
    const { service, port } = readPage(wanted.page)
    if (service !== (now.service ?? null)) changes.service = service
    if (port !== (now.port ?? null)) changes.port = port
  } else if (wanted.port !== undefined) {
    const port = wanted.port.trim() === '' ? null : Number(wanted.port)
    if (port !== (now.port ?? null)) changes.port = port
  }
  if (redirect !== (now.redirect_to ?? null)) changes.redirect_to = redirect
  if (writeHeaders(wanted.headers) !== writeHeaders(now.headers)) changes.headers = wanted.headers
  if (wanted.plain_http !== now.plain_http) changes.plain_http = wanted.plain_http
  return changes
}

/**
 * The main address of a one-click service, and what it can be changed to. Without `now` it is one
 * that Podnest does not know.
 */
export function mainAddressChoices(
  { kind, url, settings, live_deploy_id }: Service,
  domains: Pick<Domain, 'host' | 'path' | 'redirect_to' | 'status'>[],
): { now?: string; others: string[] } {
  if (kind !== 'template' || !live_deploy_id) return { others: [] }
  const ours = url?.replace(/^https?:\/\//, '')
  const { main_addresses } = settings as { main_addresses?: Record<string, string> }
  const main = Object.values(main_addresses ?? {})
  const able = domains.filter(
    ({ host, path, redirect_to, status }) =>
      !isStar(host) && path === '/' && !redirect_to && stateOf(status).step === 'done',
  )
  const others = able.map(({ host }) => host).filter((host) => !main.includes(host))
  // With several, Podnest's own address belongs to only one of them.
  if (ours && main.length === 1) others.push(ours)
  return { now: main[0] ?? ours, others }
}
