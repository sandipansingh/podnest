import { expect, test } from 'vitest'
import { isLong, left } from './words'

test('characters are counted as the server does', () => {
  expect(left('')).toBe(2000)
  expect(left('  a👋\n')).toBe(1998)
  expect(left('ü'.repeat(2001))).toBe(-1)
  // It saves a line end as one character.
  expect(left('a\r\nb')).toBe(1997)
})

test('only a long note is cut', () => {
  expect(isLong('Ask Dana before you restart this.')).toBe(false)
  expect(isLong('1\n2\n3')).toBe(false)
  expect(isLong('1\n2\n3\n4')).toBe(true)
  expect(isLong('a'.repeat(400))).toBe(true)
})
