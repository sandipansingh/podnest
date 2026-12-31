import { expect, test } from 'vitest'
import { dnsStateOf, madeAt } from './domain'

const dns_account = {
  account: 'Our Cloudflare',
  zone: 'shop.com',
  state: 'made',
  missing: [],
  made: ['A shop.com 203.0.113.7'],
}

test('a record that Podnest made is not asked of a person', () => {
  expect(madeAt({ dns_account }, 'A shop.com 203.0.113.7')).toBe('Our Cloudflare')
  expect(madeAt({ dns_account }, 'A shop.com 203.0.113.8')).toBeUndefined()
  expect(madeAt({ dns_account }, null)).toBeUndefined()
  expect(madeAt({}, 'A shop.com 203.0.113.7')).toBeUndefined()
})

test('an offer has no status until somebody chooses it', () => {
  expect(dnsStateOf('possible').word).toBeUndefined()
  expect(dnsStateOf('working').word).toBe('Working')
  expect(dnsStateOf('constructor').word).toBeUndefined()
})
