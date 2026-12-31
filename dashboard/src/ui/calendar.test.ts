import { expect, test } from 'vitest'
import { monthOf, moved, inside } from './calendar'

test('a month has whole weeks, from Monday or Sunday', () => {
  const from = monthOf('2027-01-15', 1)
  expect(from[0]).toBe('2026-12-28')
  expect(from).toHaveLength(35)
  expect(monthOf('2027-01-15', 7)[0]).toBe('2026-12-27')
  // February 2027 starts on a Monday and has four weeks.
  expect(monthOf('2027-02-01', 1)).toHaveLength(28)
})

test('the keys go by day, week and month', () => {
  expect(moved('2026-12-31', 'ArrowRight', 1)).toBe('2027-01-01')
  expect(moved('2026-12-31', 'ArrowUp', 1)).toBe('2026-12-24')
  expect(moved('2027-01-31', 'PageDown', 1)).toBe('2027-02-28')
  expect(moved('2027-03-31', 'PageUp', 1)).toBe('2027-02-28')
  expect(moved('2026-12-31', 'Home', 1)).toBe('2026-12-28')
  expect(moved('2026-12-31', 'End', 1)).toBe('2027-01-03')
  expect(moved('2026-12-31', 'a', 1)).toBeUndefined()
})

test('only days between the first and the last one can be chosen', () => {
  expect(inside('2026-12-31', '2026-12-31', '')).toBe(true)
  expect(inside('2026-12-30', '2026-12-31', '')).toBe(false)
  expect(inside('2027-01-02', '', '2027-01-01')).toBe(false)
})
