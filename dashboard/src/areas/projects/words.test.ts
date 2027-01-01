import { expect, test } from 'vitest'
import type { Deploy, Service } from '../../api/schema'
import { countOf, fromNow, stateOfApp, waitsFor } from './words'

const app = (more: Partial<Service> = {}) => ({ stopped: false, live_deploy_id: null, ...more })
const deploy = (more: Partial<Deploy>) => ({ state: 'ready', live: false, ...more }) as Deploy

test('the state of an app comes from what visitors see and from its newest deploy', () => {
  const live = app({ live_deploy_id: 'dep_1' })
  expect(stateOfApp(app(), undefined)).toEqual({ word: 'Not deployed', look: 'asleep' })
  expect(stateOfApp(app(), deploy({ state: 'queued' })).word).toBe('Waiting')
  expect(stateOfApp(app(), deploy({ state: 'failed' }))).toEqual({ word: 'Failed', look: 'failed' })
  expect(stateOfApp(app(), deploy({ state: 'canceled' })).word).toBe('Not live')
  expect(stateOfApp(live, deploy({ live: true })).word).toBe('Live')
  // Visitors still see the one before.
  expect(stateOfApp(live, deploy({ state: 'failed' })).word).toBe('Live')
  expect(stateOfApp(live, deploy({ state: 'building' }))).toEqual({
    word: 'Live, building',
    look: 'building',
  })
})

test('a stopped app says so, until a new version is on its way', () => {
  const stopped = app({ stopped: true, live_deploy_id: 'dep_1' })
  expect(stateOfApp(stopped, deploy({ live: true }))).toEqual({ word: 'Stopped', look: 'asleep' })
  expect(stateOfApp(stopped, deploy({ state: 'building' })).word).toBe('Building')
})

test('a time is said in both directions', () => {
  const day = 24 * 60 * 60_000
  expect(fromNow(1000, 1000 + 2 * day)).toBe('2 days ago')
  expect(fromNow(6.5 * day, 0)).toBe('in 6 days')
  expect(fromNow(90 * 60_000, 0)).toBe('in 1 hour')
  expect(fromNow(1000, 0)).toBe('in less than a minute')
  expect(fromNow(0, 1000)).toBe('just now')
})

test('what an environment holds is counted', () => {
  const [one, other] = [{ kind: 'app' as const }, { kind: 'database' as const }]
  expect(countOf([])).toBe('Empty')
  expect(countOf([one, other, one])).toBe('2 apps, 1 database')
  expect(countOf([other])).toBe('1 database')
})

test('it says what has to come back first', () => {
  const said = waitsFor({ id: 'prj_1', kind: 'project', name: 'Shop' })
  expect(said).toBe('Can come back after its project Shop, which is in the bin too.')
  expect(waitsFor({ id: 'prj_1', kind: 'project', name: null })).toContain(
    'after its project, which',
  )
})
