import { expect, test } from 'vitest'
import { parts, rowsInView } from './rows'

test('only the rows in view are drawn, with some around them', () => {
  expect(rowsInView({ top: 0, height: 200, count: 50_000, row: 20, extra: 5 })).toEqual([0, 15])
  expect(rowsInView({ top: 2_000, height: 200, count: 50_000, row: 20, extra: 5 })).toEqual([
    95, 115,
  ])
  expect(rowsInView({ top: 1e9, height: 200, count: 30, row: 20, extra: 5 })).toEqual([15, 30])
  expect(rowsInView({ top: 0, height: 200, count: 0, row: 20, extra: 5 })).toEqual([0, 0])
})

test('a text is divided where the search is found', () => {
  expect(parts('Get and get', 'get')).toEqual([
    { at: 0, text: 'Get', found: true },
    { at: 3, text: ' and ', found: false },
    { at: 8, text: 'get', found: true },
  ])
  expect(parts('nothing', '')).toEqual([{ at: 0, text: 'nothing', found: false }])
  expect(parts('nothing', 'x')).toEqual([{ at: 0, text: 'nothing', found: false }])
  // Its lower case is longer than itself.
  expect(
    parts('İİİ get', 'get')
      .map((part) => part.text)
      .join(''),
  ).toBe('İİİ get')
  expect(parts('a'.repeat(500), 'a').length).toBeLessThanOrEqual(101)
})
