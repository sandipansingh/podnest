import { expect, test } from 'vitest'
import { type Schedule, describe, read, write } from './schedule'

test.each<[string, Schedule, string]>([
  ['0 * * * *', { every: 'hour', minute: 0 }, 'Every hour'],
  ['15 * * * *', { every: 'hour', minute: 15 }, 'Every hour, 15 minutes past'],
  ['30 3 * * *', { every: 'day', time: '03:30' }, 'Every day at 03:30'],
  ['0 22 * * 1', { every: 'week', day: 1, time: '22:00' }, 'Every Monday at 22:00'],
  ['5 0 14 * *', { every: 'month', day: 14, time: '00:05' }, 'On day 14 of every month at 00:05'],
])('%s can be chosen without knowing cron', (cron, schedule, words) => {
  expect(read(cron)).toEqual(schedule)
  expect(write(schedule)).toBe(cron)
  expect(describe(cron)).toBe(words)
})

test('Sunday has two numbers in cron', () => {
  expect(read('0 3 * * 7')).toEqual({ every: 'week', day: 0, time: '03:00' })
})

test.each([
  '0 3 * * 1-5',
  '*/10 * * * *',
  '0 3 1 1 *',
  '0 3 1 * 1',
  '0 25 * * *',
  '0 3 0 * *',
  'x',
])('%s is kept as it is', (cron) => {
  expect(read(cron)).toEqual({ every: 'own', cron })
  expect(write({ every: 'own', cron: ` ${cron} ` })).toBe(cron)
  expect(describe(cron)).toBe(`Own schedule: ${cron}`)
})
