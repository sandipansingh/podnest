import { expect, test } from 'vitest'
import { countryName, dayName, totals } from './numbers'

const day = (visitors: number, views: number, requests = 0, errors = 0) => ({
  at: 0,
  visitors,
  views,
  requests,
  errors,
})

test('visitors are shown for each day, and the rest is added up', () => {
  expect(totals([day(2, 5, 9, 1), day(4, 5, 1)])).toEqual({
    visitorsADay: 3,
    views: 10,
    requests: 10,
    errors: 1,
  })
  expect(totals([]).visitorsADay).toBe(0)
})

test('a day has the same name in every time zone', () => {
  expect(dayName(Date.UTC(2026, 11, 31))).toBe('Dec 31')
})

test('a country has its name', () => {
  expect(countryName('IN')).toBe('India')
  expect(countryName('*')).toBe('*')
})
