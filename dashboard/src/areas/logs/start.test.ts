import { expect, test } from 'vitest'
import { type Filter, LogLines } from './lines'
import { FIRST, moreThan, startText } from './start'

const none: Filter = { search: '', stream: null, source: null, since: null }
const START = new Date(2026, 11, 31, 14, 3, 20).getTime()
const filled = (count: number) => {
  const lines = new LogLines()
  lines.add(
    Array.from({ length: count }, (_, at) => ({
      at_ms: START + at,
      source: 'shop',
      stream: 'out' as const,
      text: `line ${at}`,
    })),
  )
  return lines
}
const says = (count: number, filter: Partial<Filter>, asked = FIRST) =>
  startText(filled(count), { ...none, ...filter }, asked)

test('a filter that reaches further back than the lines says where they start', () => {
  const text = 'The lines here start at 31 Dec, 14:03:20. What was written before is not searched.'
  expect(says(1000, { since: START - 1 })).toBe(text)
  expect(says(1000, { search: 'error' })).toBe(text)
})

test('nothing is said where nothing is missing', () => {
  expect(says(1000, {})).toBeUndefined()
  expect(says(1000, { search: ' ' })).toBeUndefined()
  expect(says(1000, { since: START })).toBeUndefined()
  // The whole log is here.
  expect(says(999, { since: START - 1, search: 'error' })).toBeUndefined()
  expect(says(0, { search: 'error' })).toBeUndefined()
  expect(says(1000, { search: 'error' }, 10_000)).toBeUndefined()
})

test('more old lines can be asked for twice', () => {
  expect(moreThan(FIRST)).toBe(10_000)
  expect(moreThan(10_000)).toBe(40_000)
  expect(moreThan(40_000)).toBeUndefined()
})
