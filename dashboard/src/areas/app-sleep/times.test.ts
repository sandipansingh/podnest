import { expect, test } from 'vitest'
import { timeOf, timesFor } from './times'

test('a time is said in its largest whole unit', () => {
  expect([5, 60, 90, 180, 1440, 10_080].map(timeOf)).toEqual([
    '5 minutes',
    '1 hour',
    '90 minutes',
    '3 hours',
    '1 day',
    '7 days',
  ])
})

test('an unusual time that is saved can be chosen too', () => {
  expect(timesFor(45).slice(0, 4)).toEqual([15, 30, 45, 60])
  expect(timesFor(30)).toEqual(timesFor(null))
})
