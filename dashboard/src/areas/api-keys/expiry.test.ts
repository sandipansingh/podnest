import { expect, test } from 'vitest'
import { expiryOf, isOver } from './expiry'

test('a key ends after the chosen days, or never', () => {
  expect(expiryOf('30', 1000)).toBe(1000 + 30 * 24 * 60 * 60 * 1000)
  expect(expiryOf('never', 1000)).toBeNull()
  // Anything else must not make a key that never ends.
  expect(() => expiryOf('', 1000)).toThrow()
})

test('a key is over at its last moment, as on the server', () => {
  expect(isOver(1000, 1000)).toBe(true)
  expect(isOver(1001, 1000)).toBe(false)
  expect(isOver(null, 1000)).toBe(false)
})
