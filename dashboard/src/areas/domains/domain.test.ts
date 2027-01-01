import { expect, test } from 'vitest'
import {
  certificateOf,
  changesOf,
  detailsOf,
  problemOf,
  type Domain,
  readHeaders,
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
  status: 'live',
  used_anyway: false,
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
  }
  expect(changesOf(domain, same)).toEqual({})
  expect(changesOf(domain, { ...same, port: '' })).toEqual({ port: null })
  expect(changesOf(domain, { ...same, headers: {} })).toEqual({ headers: {} })
  expect(changesOf({ ...domain, redirect_to: 'a.com' }, same)).toEqual({ redirect_to: null })
  expect(changesOf(domain, { ...same, path: '' })).toEqual({})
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
