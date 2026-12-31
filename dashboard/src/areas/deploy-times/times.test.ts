import { expect, test } from 'vitest'
import { daysInWords, inWords, localInput, nextNight, timeOf } from './times'

test('days next to each other become one word', () => {
  expect(daysInWords([5])).toBe('Friday')
  expect(daysInWords([7, 6])).toBe('Saturday and Sunday')
  expect(daysInWords([1, 2, 3, 4, 5])).toBe('Monday to Friday')
  expect(daysInWords([1, 3, 5, 6, 7])).toBe('Monday, Wednesday, Friday to Sunday')
  expect(daysInWords([1, 2, 3, 4, 5, 6, 7])).toBe('Every day')
})

test('a quiet time says when it ends', () => {
  expect(inWords({ days: [5], from: '17:00', until: '20:00' })).toBe('Friday, 17:00 to 20:00')
  expect(inWords({ days: [1, 2], from: '22:00', until: '06:00' })).toBe(
    'Monday and Tuesday, 22:00 to 06:00 on the next day',
  )
  expect(inWords({ days: [6], from: '09:00', until: '00:00' })).toBe('Saturday, 09:00 to midnight')
  expect(inWords({ days: [6, 7], from: '00:00', until: '00:00' })).toBe(
    'Saturday and Sunday, all day',
  )
})

test('a chosen time goes to the field and back', () => {
  const at = new Date(2027, 0, 4, 3, 30).getTime()
  expect(localInput(at)).toBe('2027-01-04T03:30')
  expect(timeOf('2027-01-04T03:30')).toBe(at)
  expect(timeOf('')).toBeUndefined()
})

test('the first suggestion is the next night, or the end of the quiet time', () => {
  const evening = new Date(2027, 0, 4, 21, 12).getTime()
  expect(localInput(nextNight(evening))).toBe('2027-01-05T03:00')
  const early = new Date(2027, 0, 4, 1, 0).getTime()
  expect(localInput(nextNight(early))).toBe('2027-01-04T03:00')
})
