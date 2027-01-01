import { expect, test } from 'vitest'
import { endInWords, endOf, lastDay } from './ends'

test('a last day counts in full', () => {
  const end = endOf('2027-01-31')!
  expect(new Date(end)).toEqual(new Date(2027, 1, 1))
  expect(lastDay(end)).toBe('2027-01-31')
  expect(endInWords(end, end - 1)).toBe('Until 31 Jan 2027')
  expect(endInWords(end, end)).toBe('Ended')
})

test('no day means no end', () => {
  expect(endOf('')).toBeNull()
  expect(lastDay(null)).toBe('')
  expect(lastDay(undefined)).toBe('')
})

test('saving another change of somebody does not move an end at noon', () => {
  const noon = new Date(2027, 0, 31, 12).getTime()
  expect(lastDay(noon)).toBe('2027-01-31')
  expect(endOf('2027-01-31', noon)).toBe(noon)
  expect(endOf('2027-02-01', noon)).toBe(new Date(2027, 1, 2).getTime())
})
