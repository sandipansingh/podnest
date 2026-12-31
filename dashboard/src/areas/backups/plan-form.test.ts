import { expect, test } from 'vitest'
import type { BackupPlan } from '../../api/schema'
import { limit, planChanges } from './plan-form'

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
const form = { store_id: 'sto_1', schedule: '0 3 * * *', time_zone: 'UTC' }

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
