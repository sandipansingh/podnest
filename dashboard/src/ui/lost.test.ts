import { expect, test } from 'vitest'
import { mayLoadAgain } from './lost'

function memory(): Pick<Storage, 'getItem' | 'setItem'> {
  const kept = new Map<string, string>()
  return { getItem: (key) => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value) }
}
const MINUTE = 60_000

test('a page loads again by itself once, and never in a loop', () => {
  const kept = memory()
  expect(mayLoadAgain(kept, true, 0)).toBe(true)
  expect(mayLoadAgain(kept, true, 5_000)).toBe(false)
  // A slow connection can take minutes to fail.
  expect(mayLoadAgain(kept, true, 5 * MINUTE)).toBe(false)
  expect(mayLoadAgain(kept, true, 11 * MINUTE)).toBe(true)
  expect(mayLoadAgain(kept, true, 12 * MINUTE)).toBe(false)
})

test('without a connection it stays, because the browser would only show its own error', () => {
  const kept = memory()
  expect(mayLoadAgain(kept, false, 0)).toBe(false)
  expect(mayLoadAgain(kept, true, 1)).toBe(true)
})

test('it stays if the browser keeps nothing, because it could not tell a loop', () => {
  const refuses = () => {
    throw new DOMException('refused', 'SecurityError')
  }
  expect(mayLoadAgain({ getItem: refuses, setItem: refuses }, true, 0)).toBe(false)
  expect(mayLoadAgain({ getItem: () => null, setItem: refuses }, true, 0)).toBe(false)
})
