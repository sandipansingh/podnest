import { expect, test } from 'vitest'
import type { Plan } from '../../api/schema'
import { bringsBackAValue, previewOf } from './plan'

const plan = (part: Partial<Plan>): Plan => ({
  id: 'plan_1',
  team_id: 'team_1',
  target_type: 'env var',
  action: 'env_vars.change',
  actor_id: 'key_1',
  actor_type: 'mcp',
  hidden_value: false,
  state: 'waiting',
  expires_at: 0,
  preview: {},
  ...part,
})

test('a preview that is not as expected does not break the page', () => {
  expect(previewOf(plan({ preview: null }))).toEqual({
    before: undefined,
    after: undefined,
    warnings: [],
  })
  expect(previewOf(plan({ preview: { warnings: 'no list' } })).warnings).toEqual([])
})

test('an undo that brings an older value back says so', () => {
  const undo = { undo_of: 'aud_1' }
  expect(bringsBackAValue(plan({ ...undo, action: 'env_vars.create' }))).toBe(true)
  const changed = { ...undo, preview: { after: { version: 'new' } } }
  expect(bringsBackAValue(plan(changed))).toBe(true)
  // The value stays, only something else changes.
  expect(bringsBackAValue(plan({ ...undo, preview: { after: { version: 'ab12' } } }))).toBe(false)
  expect(bringsBackAValue(plan({ ...undo, action: 'projects.rename' }))).toBe(false)
  expect(bringsBackAValue(plan({ action: 'env_vars.create' }))).toBe(false)
})
