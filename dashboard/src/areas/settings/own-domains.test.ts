import { expect, test } from 'vitest'
import { appsFor, readOwn, startWith } from './own-domains'

test('a free address is not offered as a domain of your own', () => {
  expect(startWith('podnest.203.0.113.7.sslip.io')).toBe('')
  expect(startWith('deploy.shop.com')).toBe('deploy.shop.com')
  expect(startWith(null)).toBe('')
})

test('the apps get a name next to the dashboard, never above it', () => {
  expect(appsFor('deploy.shop.com')).toBe('apps.shop.com')
  expect(appsFor('https://Deploy.shop.com/')).toBe('apps.shop.com')
  expect(appsFor('shop.com')).toBe('apps.shop.com')
  expect(appsFor('deploy')).toBe('')
  expect(appsFor('')).toBe('')
})

test('domains are read as people type them', () => {
  expect(readOwn('*.apps.shop.com').host).toBe('apps.shop.com')
  expect(readOwn('https://deploy.shop.com/').host).toBe('deploy.shop.com')
  expect(readOwn('a.*.shop.com').problem).toBeDefined()
})
