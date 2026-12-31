import { expect, test } from 'vitest'
import type { OldLogLine } from '../../api/schema'
import { range, searchedTo, size, together } from './pages'

const line = (at_ms: number, deploy_number: number | null): OldLogLine => ({
  at_ms,
  source: 'web',
  stream: 'out',
  text: `${at_ms}`,
  deploy_id: null,
  deploy_number,
})

test('pages become one list with the oldest line first', () => {
  const pages = [
    { items: [line(4, 2), line(3, 2)], next: '1.1', searched_to: 3 },
    { items: [line(2, 1)], next: '1.0', searched_to: 2 },
    { items: [], next: null, searched_to: null },
  ]
  const lines = together(pages, false)
  expect(lines.shown.map((one) => one.at_ms)).toEqual([2, 3, 4])
  expect(lines.sources).toEqual(['Deploy 1', 'Deploy 2'])
  expect(lines.shownDropped).toBe(-3)
  expect(together(pages, true).sources).toEqual(['web'])
  expect(searchedTo(pages)).toBe(2)
  expect(searchedTo([])).toBeUndefined()
})

test('a chosen time counts to the end of its last minute', () => {
  expect(range(null, 0, '', '')).toEqual({})
  expect(range('1', 3_600_005, '', '')).toEqual({ from: 5 })
  expect(range('own', 0, '', '')).toEqual({})
  const [from, to] = ['2026-12-31T10:00', '2026-12-31T10:05']
  expect(range('own', 0, from, to)).toEqual({
    from: new Date(from).getTime(),
    to: new Date(to).getTime() + 59_999,
  })
})

test('sizes are short', () => {
  expect([0, 10, 5 * 1024 * 1024 + 9].map(size)).toEqual(['0 KB', '1 KB', '5 MB'])
})
