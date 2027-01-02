import { expect, test } from 'vitest'
import type { Service } from '../../api/schema'
import {
  certificateOf,
  changesOf,
  detailsOf,
  mainAddressChoices,
  pageChoices,
  pagesOf,
  problemOf,
  type Domain,
  readHeaders,
  readParts,
  readRecord,
  stateOf,
  writeHeaders,
} from './domain'

const domain: Domain = {
  id: 'dom_1',
  host: 'shop.com',
  path: '/',
  port: 3000,
  redirect_to: null,
  headers: { 'X-Frame-Options': 'DENY' },
  access_rules: {},
  plain_http: false,
  status: 'live',
  used_anyway: false,
  is_off: false,
  parts: [],
}

test('reads a DNS record into its parts', () => {
  expect(readRecord('A shop.com 203.0.113.7')).toEqual({
    type: 'A',
    name: 'shop.com',
    value: '203.0.113.7',
  })
  expect(readRecord('CNAME  www.shop.com  shop.com')?.type).toBe('CNAME')
  expect(readRecord('TXT _podnest.shop.com podnest-team=1f0c')).toEqual({
    type: 'TXT',
    name: '_podnest.shop.com',
    value: 'podnest-team=1f0c',
  })
  for (const other of [undefined, null, '', 'Ask your provider', 'A shop.com']) {
    expect(readRecord(other), String(other)).toBeUndefined()
  }
})

test('an unknown state is shown as the server wrote it, and never as live', () => {
  expect(stateOf('live')).toMatchObject({ word: 'Live', step: 'done' })
  expect(stateOf('waiting_for_dns')).toMatchObject({ word: 'Waiting for DNS', step: 'dns' })
  expect(stateOf('something_new')).toMatchObject({ word: 'something new', step: 'unknown' })
})

test('headers survive being written and read', () => {
  const headers = {
    'X-Frame-Options': 'DENY',
    'Content-Security-Policy': "default-src 'self'; img-src https://a.b",
  }
  expect(readHeaders(writeHeaders(headers))).toEqual({ headers })
  expect(readHeaders('\n  \n')).toEqual({ headers: {} })
  expect(writeHeaders(null)).toBe('')
})

test('a wrong header names its line', () => {
  expect(readHeaders('X-A: 1\nnonsense').problem).toContain('Line 2')
  expect(readHeaders('Bad Name: 1').problem).toContain('Line 1')
  expect(readHeaders('X-A:').problem).toContain('Line 1')
  expect(readHeaders('X-A: 1\nx-a: 2').problem).toContain('Line 2')
})

test('sends only what changed, and null for what was emptied', () => {
  const same = {
    path: '/',
    port: '3000',
    redirect_to: '',
    headers: domain.headers as Record<string, string>,
    plain_http: false,
  }
  expect(changesOf(domain, same)).toEqual({})
  expect(changesOf(domain, { ...same, plain_http: true })).toEqual({ plain_http: true })
  expect(changesOf(domain, { ...same, port: '' })).toEqual({ port: null })
  expect(changesOf(domain, { ...same, headers: {} })).toEqual({ headers: {} })
  expect(changesOf({ ...domain, redirect_to: 'a.com' }, same)).toEqual({ redirect_to: null })
  expect(changesOf(domain, { ...same, path: '' })).toEqual({})
})

test('a domain of a project leads to a page from a list', () => {
  const pages = pagesOf([
    { name: 'api', state: 'running', restarts: 0, ports: [80] },
    { name: 'db', state: 'running', restarts: 0 },
    { name: 'minio', state: 'running', restarts: 0, ports: [9000, 9001] },
  ])
  const names = (now?: { service?: string; port?: number }) => {
    const choices = pageChoices(pages, now as Domain | undefined)
    return [choices.now, ...choices.all.map(({ name }) => name)]
  }
  const all = ['api, port 80', 'minio, port 9000', 'minio, port 9001']
  const usual = 'The first page, or as in the settings'
  expect(names()).toEqual(['', usual, ...all])
  expect(names({ service: 'minio', port: 9001 })).toEqual(['minio:9001', usual, ...all])
  // Only the port is known, and several pages can have it.
  expect(names({ port: 80 })).toEqual(['', 'Not chosen (port 80)', ...all])
  expect(names({ service: 'old', port: 1 })).toEqual(['old:1', usual, ...all, 'old, port 1'])

  const same = { path: '/', redirect_to: '', headers: { 'X-A': '1' }, plain_http: false }
  const now: Domain = { ...domain, headers: same.headers }
  expect(changesOf(now, same)).toEqual({})
  expect(changesOf(now, { ...same, page: 'api:3000' })).toEqual({ service: 'api' })
  expect(changesOf({ ...now, service: 'api' }, { ...same, page: '' })).toEqual({
    service: null,
    port: null,
  })
  expect(detailsOf({ ...now, headers: {}, service: 'api' })).toEqual(['api, port 3000'])
})

test('says who looks after the certificate', () => {
  const at = (status: string) => certificateOf({ ...domain, status }, false)
  expect(at('live')).toBe('Renews by itself')
  expect(at('waiting_for_certificate')).toBe('On its way')
  expect(at('waiting_for_dns')).toBe('Not yet')
  expect(at('failed')).toBe('Not yet')
  expect(certificateOf({ ...domain, certificate_id: 'crt_1' }, false)).toBe('Your own')
  expect(certificateOf(domain, true)).toBe('From Cloudflare')
  // A single name can use a DNS account, but only a star needs one.
  const star_certificate = { account: 'Our DNS', state: 'possible' }
  const status = 'waiting_for_dns'
  expect(certificateOf({ ...domain, status, star_certificate }, false)).toBe('Not yet')
  const star = { ...domain, host: '*.shop.com', star_certificate }
  expect(certificateOf(star, false)).toBe('Needs a DNS account')
})

test('does not say the name of a domain twice', () => {
  const at = (problem?: string | null) => problemOf({ ...domain, problem })
  expect(at('shop.com leads to 198.51.100.7.')).toBe('Leads to 198.51.100.7.')
  expect(at('The server of shop.com is away.')).toBe('The server of shop.com is away.')
  expect(at('shop.com.au leads away.')).toBe('shop.com.au leads away.')
  expect(at(null)).toBeUndefined()
})

test('says where a domain leads', () => {
  expect(detailsOf(domain)).toEqual(['Port 3000', '1 header'])
  expect(detailsOf({ ...domain, port: null, headers: {}, path: '/blog' })).toEqual(['Only /blog'])
  // A port means nothing while visitors are led away.
  expect(detailsOf({ ...domain, headers: {}, redirect_to: 'www.shop.com' })).toEqual([
    'Leads visitors to www.shop.com',
  ])
  expect(detailsOf({ ...domain, port: null, headers: {} })).toEqual([])
})

test('a live domain can become the main address of a one-click service', () => {
  const service = {
    kind: 'template',
    url: 'https://blog.apps.test',
    live_deploy_id: 'dep_1',
    settings: { template: 'blog' },
  } as unknown as Service
  const choices = (settings: object, domains = [domain]) =>
    mainAddressChoices({ ...service, settings } as Service, domains)
  expect(choices({})).toEqual({ now: 'blog.apps.test', others: ['shop.com'] })
  // And back, for example before the domain is removed.
  expect(choices({ main_addresses: { HOST: 'shop.com' } })).toEqual({
    now: 'shop.com',
    others: ['blog.apps.test'],
  })
  const unfit = [
    { ...domain, host: '*.shop.com' },
    { ...domain, path: '/blog' },
    { ...domain, redirect_to: 'other.com' },
    { ...domain, status: 'waiting_for_dns' },
  ]
  expect(choices({}, unfit).others).toEqual([])
  expect(mainAddressChoices({ ...service, kind: 'app' }, [domain]).others).toEqual([])
})

test('paths of other apps are read, and mistakes named', () => {
  const line = { key: 1, path: 'api/', app: 'svc_api', port: '', strip: true }
  const api = { path: '/api', service_id: 'svc_api', port: null, strip: true }
  const empty = { key: 2, path: ' ', app: '', port: '', strip: false }
  expect(readParts([line, empty])).toEqual({ parts: [api] })
  expect(readParts([{ ...line, port: '8080' }]).parts).toEqual([{ ...api, port: 8080 }])
  expect(readParts([line, { ...line, path: '/api' }]).problem).toBe('The path /api is there twice.')
  expect(readParts([{ ...line, app: '' }]).problem).toBe('Choose the app for /api.')
  expect(readParts([{ ...line, path: '/' }]).problem).toBe('A path looks like /api.')
  expect(detailsOf({ ...domain, redirect_to: null, parts: [api] })).toContain('Other apps at /api')
})
