import { expect, test } from 'vitest'
import type { BackupPlan } from '../../api/schema'
import { keepsOf, limit, mayLose, planChanges } from './plan-form'

const plan: BackupPlan = {
  id: 'pln_1',
  service_id: 'svc_1',
  store_id: 'sto_1',
  schedule: '0 3 * * *',
  time_zone: 'UTC',
  keep_count: 7,
  keep_days: null,
  enabled: true,
}
const none = {
  keep_count: null,
  keep_days: null,
  keep_daily: null,
  keep_weekly: null,
  keep_monthly: null,
}
const form = { ...none, store_id: 'sto_1', schedule: '0 3 * * *', time_zone: 'UTC' }

test('an empty limit means no limit', () => {
  expect(limit('')).toBeNull()
  expect(limit(' 7 ')).toBe(7)
})

test('only what changed is sent, and 0 takes a limit away', () => {
  expect(planChanges(plan, { ...form, keep_count: 7, keep_days: null })).toEqual({})
  expect(planChanges(plan, { ...form, keep_count: null, keep_days: 30 })).toEqual({
    keep_count: 0,
    keep_days: 30,
  })
  expect(
    planChanges(plan, { ...form, schedule: '0 * * * *', keep_count: 7, keep_days: null }),
  ).toEqual({ schedule: '0 * * * *' })
})

test('the address to call is sent only if somebody typed one or takes it away', () => {
  const same = { ...form, keep_count: 7, keep_days: null }
  expect(planChanges({ ...plan, calls: true }, { ...same, call_url: undefined })).toEqual({})
  expect(planChanges(plan, { ...same, call_url: '' })).toEqual({ call_url: '' })
})

const numbers = { count: '7', days: '30', daily: '7', weekly: '4', monthly: '' }

test('only the chosen way to keep backups is sent', () => {
  expect(keepsOf('newest', numbers)).toEqual({ ...none, keep_count: 7, keep_days: 30 })
  const byTime = keepsOf('time', numbers)
  expect(byTime).toEqual({ ...none, keep_daily: 7, keep_weekly: 4 })
  expect(planChanges(plan, { ...form, ...byTime })).toEqual({
    keep_count: 0,
    keep_daily: 7,
    keep_weekly: 4,
  })
})

test('the server is asked first only if backups can go', () => {
  expect(mayLose({ store_id: 'sto_2', schedule: '0 4 * * *' })).toBe(false)
  expect(mayLose({ keep_count: 3 })).toBe(true)
  expect(mayLose({ keep_weekly: 0 })).toBe(true)
  // Another zone has other days.
  expect(mayLose({ time_zone: 'Asia/Kolkata' })).toBe(true)
})
