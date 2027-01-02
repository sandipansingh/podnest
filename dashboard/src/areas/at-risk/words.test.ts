import { expect, test } from 'vitest'
import type { AtRiskService } from '../../api/schema'
import { summary, verdict } from './words'

const now = Date.UTC(2027, 0, 2, 12)
const hour = 60 * 60 * 1000
const copy = (hours: number, checked = true) => ({
  backup_id: 'bak_1',
  made_at: now - hours * hour,
  checked,
  store_name: 'Box',
  store_fails: false,
  left_out: [] as string[],
})
const service: AtRiskService = {
  id: 'svc_1',
  name: 'shop',
  kind: 'database',
  project_id: 'prj_1',
  project_name: 'Shop',
  environment_name: 'production',
  planned: true,
  parts: [],
  folders: [],
}

test('a good copy elsewhere is named with its place, and says how much would be gone', () => {
  const safe = verdict({ ...service, safe: copy(5) }, now)
  expect(safe).toEqual({
    word: 'Has a copy',
    look: 'live',
    lost: 'What changed since the copy in Box, made 5 hours ago.',
  })
})

test('no copy, or one on the same server, is not safe', () => {
  expect(verdict(service, now)).toMatchObject({
    word: 'Not safe',
    look: 'failed',
    lost: 'Everything. It has no good backup.',
  })
  expect(verdict({ ...service, same_server: copy(1) }, now).lost).toContain('on the same server')
})

test('copies that get old, or were never tried, are pointed out', () => {
  expect(verdict({ ...service, safe: copy(5), planned: false }, now).word).toBe('Gets old')
  expect(verdict({ ...service, safe: copy(24 * 9) }, now).word).toBe('Gets old')
  expect(verdict({ ...service, safe: copy(5, false) }, now).word).toBe('Not checked')
})

test('a copy that leaves something out, or whose place fails, never looks fine', () => {
  const part = { ...service, safe: { ...copy(5), left_out: ['the database reports'] } }
  expect(verdict(part, now)).toMatchObject({ word: 'Partly safe', look: 'building' })
  expect(verdict(part, now).lost).toContain('not in this copy: the database reports.')
  const lost = { ...service, safe: { ...copy(5), store_fails: true } }
  expect(verdict(lost, now)).toMatchObject({ word: 'Place fails', look: 'failed' })
})

test('folders of the server and single databases are named', () => {
  const app: AtRiskService = { ...service, kind: 'app', folders: ['/srv'] }
  expect(verdict(app, now)).toMatchObject({ word: 'Look yourself', look: 'building' })
  expect(verdict({ ...app, safe: copy(5) }, now).lost).toContain('server folders: /srv')
  const parts = [{ name: 'db', copy: copy(5) }]
  expect(verdict({ ...service, kind: 'compose', parts }, now).lost).toBe(
    'All its files. Only the database db has a copy in another place.',
  )
})

test('the line on top counts the worst', () => {
  expect(summary([], now)).toBe('Nothing here has data of its own.')
  expect(summary([service, { ...service, safe: copy(5) }], now)).toBe(
    '1 of 2 could lose everything.',
  )
  expect(summary([{ ...service, safe: copy(5) }], now)).toContain('has a copy in another place')
  const files = { ...service, kind: 'app' as const, folders: ['/srv'] }
  expect(summary([files], now)).toBe('Podnest has no copy of some folders. Look at them yourself.')
})
