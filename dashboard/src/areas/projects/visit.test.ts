import { expect, test } from 'vitest'
import type { Domain } from '../../api/schema'
import { addressOf } from './visit'

const app = { kind: 'app', url: 'https://web.apps.test', settings: {} } as const
const domain = (host: string, more: Partial<Domain> = {}) =>
  ({ host, path: '/', redirect_to: null, status: 'live', ...more }) as Domain

test('the oldest own domain that works comes before the address every app has', () => {
  expect(addressOf(app, [domain('shop.com'), domain('b.com')])).toBe('https://shop.com')
  expect(addressOf(app, [])).toBe(app.url)
  expect(addressOf(app, undefined)).toBe(app.url)
  expect(addressOf({ ...app, url: null }, [domain('shop.com')])).toBe('https://shop.com')
})

test('a domain that nobody can open yet, or that is not the whole app, does not count', () => {
  const others = [
    domain('waits.com', { status: 'waiting_for_dns' }),
    domain('www.shop.com', { redirect_to: 'shop.com' }),
    domain('*.shop.com'),
    domain('shop.com', { path: '/docs' }),
  ]
  expect(addressOf(app, others)).toBe(app.url)
})

test('an app that visitors may not open has no address', () => {
  const closed = { ...app, url: null, settings: { reach: 'private' } }
  expect(addressOf(closed, [domain('shop.com')])).toBeNull()
})
