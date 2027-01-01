import { expect, test } from 'vitest'
import type { AppNow, PageState, PublicApp } from '../../api/schema'
import { barOf, headline, percent, podsInRow } from './words'

const DAY = 24 * 60 * 60_000
const start = Date.UTC(2026, 11, 30)
const later = start + 5 * DAY

const app = (name: string, state: AppNow): PublicApp => ({ name, state, days: [] })
const says = (state: PageState, ...apps: PublicApp[]) => headline({ state, apps }).text

test('the sentence on top says no more than what was measured', () => {
  const [shop, admin] = [app('Shop', 'up'), app('Admin', 'down')]
  expect(says('up', shop)).toBe('Everything works')
  expect(says('partly_down', shop, admin)).toBe('Down: Admin')
  expect(says('partly_down', shop, admin, app('Blog', 'down'))).toBe('2 parts are down')
  expect(says('down', admin)).toBe('Down: Admin')
  expect(says('down', admin, app('Blog', 'down'))).toBe('Everything is down')
  expect(says('up', shop, app('Worker', 'not_measured'), app('Old', 'stopped'))).toBe(
    'Everything that is measured works',
  )
  expect(says('not_measured', app('Old', 'stopped'))).toBe('Nothing is running right now')
  expect(says('not_measured')).toBe('Not measured right now')
  expect(says('not_measured', shop, app('Blog', 'not_measured'))).toBe(
    'Some parts are not measured',
  )
})

test('a day without checks is a gap and never good', () => {
  expect(barOf({ at: start, checks: 0, failed: 0 }, later)).toEqual({
    look: 'asleep',
    measured: 0,
    text: 'Not measured',
  })
})

test('a day that was measured only in part says so', () => {
  const bar = barOf({ at: start, checks: 360, failed: 0 }, later)
  expect(bar).toEqual({ look: 'live', measured: 0.25, text: 'No problems, measured for 6 hours' })
})

test('today counts only until now', () => {
  const now = start + 60 * 60_000
  expect(barOf({ at: start, checks: 59, failed: 0 }, now).measured).toBe(1)
})

test('a few failed checks are yellow, many are red', () => {
  const day = (failed: number) => barOf({ at: start, checks: 1440, failed }, later)
  expect(day(0)).toEqual({ look: 'live', measured: 1, text: 'No problems' })
  expect(day(1)).toEqual({ look: 'building', measured: 1, text: 'Down for about 1 minute' })
  expect(day(120)).toEqual({ look: 'failed', measured: 1, text: 'Down for about 2 hours' })
})

test('today is red while the app is down', () => {
  const day = { at: start, checks: 1440, failed: 14 }
  expect(barOf(day, later, true)).toEqual({
    look: 'failed',
    measured: 1,
    text: 'Down now, about 14 minutes today',
  })
  expect(barOf({ at: start, checks: 0, failed: 0 }, later, true).text).toBe('Down now')
})

test('no numbers are not 0 percent', () => {
  expect(percent(null)).toBe('No numbers yet')
  expect(percent(0)).toBe('0% uptime')
  expect(percent(99.98)).toBe('99.98% uptime')
})

test('no pod stands alone in a row', () => {
  expect([1, 5, 6, 8, 14, 50].map(podsInRow)).toEqual([1, 5, 3, 4, 7, 7])
})
