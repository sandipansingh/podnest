import { expect, test } from 'vitest'
import { asIf } from './slide'

test('the mark starts where the one before it was, with its size', () => {
  const from = { left: 10, top: 0, width: 50, height: 2 }
  const to = { left: 110, top: 0, width: 100, height: 2 }
  expect(asIf(from, to)).toBe('translate(-100px, 0px) scale(0.5, 1)')
  expect(asIf(to, to)).toBe('translate(0px, 0px) scale(1, 1)')
})
