import { expect, test } from 'vitest'
import type { DomainRegistration } from '../../api/schema'
import { stateOf } from './words'

const now = Date.UTC(2027, 0, 2, 12)
const day = 24 * 60 * 60_000
const shop: DomainRegistration = {
  name: 'shop.com',
  team_id: 'tem_1',
  hosts: ['shop.com'],
  state: 'known',
  ends_at: now + 200 * day,
  asked_at: now,
}
const at = (days: number) => stateOf({ ...shop, ends_at: now + days * day }, now)

test('the nearer the end, the louder', () => {
  expect(at(200)).toEqual({ look: 'live', word: '200 days left' })
  expect(at(29.5)).toEqual({ look: 'building', word: '29 days left' })
  expect(at(1.5)).toEqual({ look: 'failed', word: '1 day left' })
  expect(at(0.5)).toEqual({ look: 'failed', word: 'Ends today' })
  expect(at(-1)).toEqual({ look: 'failed', word: 'Ended' })
})

test('what is not known is said, and never looks fine', () => {
  for (const state of [null, 'failed', 'silent', 'not_registered'] as const) {
    expect(stateOf({ ...shop, state, ends_at: null }, now)).toMatchObject({ look: 'asleep' })
  }
  // The last known date stays while the registry is away.
  expect(stateOf({ ...shop, state: 'failed' }, now)).toEqual({
    look: 'live',
    word: '200 days left',
    why: 'The registry does not answer now.',
  })
})
