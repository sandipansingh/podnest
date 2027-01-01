import { expect, test } from 'vitest'
import type { TimelineItem } from '../../api/schema'
import { afterWhat, byDay, detailOf, kindOf, titleOf } from './timeline'

const MINUTE = 60_000
const base = { deploy: null, change: null, alert: null }
const deploy = (at: number, more = {}): TimelineItem => ({
  ...base,
  id: `dep_${at}`,
  at,
  deploy: {
    id: `dep_${at}`,
    number: 14,
    state: 'ready',
    live: true,
    trigger: 'push',
    created_at: at,
    live_at: at,
    commit_message: 'Faster search\n\nMore text',
    ...more,
  },
})
const change = (at: number, more = {}): TimelineItem => ({
  ...base,
  id: `evt_${at}`,
  at,
  change: {
    action: 'services.change',
    actor_type: 'person',
    actor_name: 'Ada',
    target_type: 'service',
    fields: ['settings.memory_mb'],
    ...more,
  },
})
const alert = (at: number, more = {}): TimelineItem => ({
  ...base,
  id: `alr_${at}`,
  at,
  alert: { rule: 'site.down', about_server: false, closed_at: null, ...more },
})

test('every kind has a title that says what happened', () => {
  expect(titleOf(deploy(1))).toBe('Deploy 14 went live')
  expect(titleOf(deploy(1, { state: 'failed', live: false, live_at: null }))).toBe(
    'Deploy 14 failed',
  )
  expect(titleOf(deploy(1, { state: 'canceled', live: false, live_at: null }))).toBe(
    'Deploy 14 was stopped',
  )
  expect(titleOf(deploy(1, { state: 'building', live: false, live_at: null }))).toBe(
    'Deploy 14 is on its way',
  )
  expect(titleOf(deploy(1, { state: 'ready', live: false, live_at: null }))).toBe(
    'Deploy 14 is ready, not live',
  )
  expect(titleOf(change(1))).toBe('Settings changed')
  expect(titleOf(change(1, { action: 'services.create' }))).toBe('App created')
  expect(titleOf(change(1, { action: 'services.stop' }))).toBe('App stopped')
  const env = { action: 'env_vars.delete', target_type: 'env var', name: 'API_KEY', fields: [] }
  expect(titleOf(change(1, env))).toBe('Env var deleted')
  const back = { action: 'deploys.rollback', target_type: 'deploy', name: '12', fields: [] }
  expect(titleOf(change(1, back))).toBe('Went back to deploy 12')
  expect(titleOf(alert(1))).toBe('The app is down')
  expect(titleOf(alert(1, { closed_at: 2 }))).toBe('The app was down')
  expect(titleOf(alert(1, { rule: 'server.lost', about_server: true, closed_at: 2 }))).toBe(
    'Its server did not answer',
  )
  expect(titleOf(alert(1, { rule: 'app.memory_high' }))).toBe('The app runs out of memory')
  expect(titleOf(alert(1, { rule: 'server.cpu_high', about_server: true, closed_at: 2 }))).toBe(
    'Its server ran out of processor time',
  )
  expect(titleOf(alert(1, { rule: 'domain.away:shop.com' }))).toBe(
    'A domain does not lead here as it should',
  )
  expect(titleOf(alert(1, { rule: 'backup.failed:db', closed_at: 2 }))).toBe('Its backup failed')
  expect(titleOf(alert(1, { rule: 'server.front_down', about_server: true }))).toBe(
    'Nobody can open the sites on its server',
  )
  expect(titleOf(alert(1, { rule: 'new.rule' }))).toBe('Alert: new.rule')
})

test('the line below says which one, without a value', () => {
  expect(detailOf(deploy(1))).toBe('Faster search')
  expect(detailOf(change(1))).toBe('Memory')
  expect(detailOf(change(1, { fields: ['settings.health_path', 'settings.new_thing'] }))).toBe(
    'Health check, new thing',
  )
  const env = { action: 'env_vars.change', target_type: 'env var', name: 'API_KEY' }
  expect(detailOf(change(1, { ...env, scope: 'service', fields: ['version'] }))).toBe('API_KEY')
  expect(detailOf(change(1, { ...env, scope: 'project', fields: ['version'] }))).toBe(
    'API_KEY, for the whole project',
  )
  expect(detailOf(change(1, { ...env, name: null, scope: 'team', fields: [] }))).toBe(
    'For the whole team',
  )
  expect(detailOf(alert(0, { closed_at: 5 * MINUTE }))).toBe('For 5 min')
  expect(detailOf(alert(0))).toBe('Still open')
})

test('an alert says what came shortly before it', () => {
  const items = [alert(20 * MINUTE), change(16 * MINUTE), deploy(8 * MINUTE)]
  expect(afterWhat(items[0]!, items)).toBe('4 min after: Settings changed')
  const failed = deploy(18 * MINUTE, { state: 'failed', live: false, live_at: null })
  // Visitors never got that one, so it broke nothing.
  expect(afterWhat(items[0]!, [items[0]!, failed, items[2]!])).toBe(
    '12 min after: Deploy 14 went live',
  )
  expect(afterWhat(alert(200 * MINUTE), items)).toBeUndefined()
  expect(afterWhat(deploy(20 * MINUTE), items)).toBeUndefined()
})

test('items stand under their day', () => {
  const noon = new Date(2026, 11, 31, 12).getTime()
  const items = [deploy(noon), change(noon - MINUTE), alert(noon - 24 * 60 * MINUTE)]
  expect(byDay(items).map((day) => day.items.length)).toEqual([2, 1])
  expect(items.map(kindOf)).toEqual(['deploy', 'change', 'alert'])
})
