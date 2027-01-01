import { expect, test } from 'vitest'
import type { RehearsalResult } from '../../api/schema'
import { lastTry } from './words'

const now = 10 * 60 * 60_000
const last: RehearsalResult = {
  deploy_id: 'dep_1',
  deploy_number: 7,
  database: 'Orders',
  backup_at: now - 3 * 60 * 60_000,
  state: 'passed',
  took_ms: 2400,
}

test('a try says how it went, and that the real database is safe', () => {
  expect(lastTry(last, now)).toBe(
    'Deploy 7: the command worked on a copy of Orders. It took 2 s. The copy is from a backup made 3 hours ago.',
  )
  expect(lastTry({ ...last, state: 'failed' }, now)).toContain('The real database was not touched.')
  expect(lastTry({ ...last, state: 'impossible' }, now)).toContain('could not be tried')
  expect(lastTry({ ...last, state: 'waiting' }, now)).toContain('now')
})
