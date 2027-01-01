import { expect, test } from 'vitest'
import { when } from './when'

const now = Date.UTC(2027, 0, 4, 12)
const minute = 60_000
const day = 24 * 60 * minute

test('says how far away a time is, on both sides of now', () => {
  expect(when(now - 20_000, now)).toBe('just now')
  expect(when(now - 3 * 60 * minute, now)).toBe('3 hours ago')
  expect(when(now - 2 * day, now)).toBe('2 days ago')
  expect(when(now - 70 * day, now)).toBe('2 months ago')
  expect(when(now + 90 * day, now)).toBe('in 3 months')
  expect(when(now + 7 * day - 1, now)).toBe('in 7 days')
  expect(when(now + 20_000, now)).toBe('in 1 minute')
})
