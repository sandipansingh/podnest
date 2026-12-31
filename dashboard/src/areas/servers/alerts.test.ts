import { expect, test } from 'vitest'
import type { Alert } from '../../api/schema'
import { choiceOf, describeAlert, describeEvents, duration, eventsOf, eventsToTick } from './alerts'

const alert: Alert = {
  id: 'alt_1',
  team_id: 'team_1',
  rule: 'site.down',
  state: 'open',
  opened_at: 0,
}

test('the events are shown as a choice and sent back the same', () => {
  expect(choiceOf(['*'])).toBe('all')
  expect(choiceOf([])).toBe('none')
  expect(choiceOf(['site.*'])).toBe('some')
  expect(eventsOf('all', ['site.*'])).toEqual(['*'])
  expect(eventsOf('none', ['site.*'])).toEqual([])
  expect(eventsOf('some', ['site.*'])).toEqual(['site.*'])
})

test('an event that a script has set can still be ticked', () => {
  const events = eventsToTick(['site.*', 'deploy.failed', '*']).map(({ event }) => event)
  expect(events).toEqual(['site.*', 'server.*', 'disk.*', 'tunnel.*', 'deploy.failed'])
})

test('what a place gets is one line', () => {
  expect(describeEvents(['*'])).toBe('Gets everything')
  expect(describeEvents([])).toBe('Paused, gets nothing')
  expect(describeEvents(['site.*', 'deploy.failed'])).toBe(
    'Gets: A site is down, or back; deploy.failed',
  )
})

test('an alert says what is wrong, also when the name is not known', () => {
  expect(describeAlert(alert, 'Shop')).toBe('Shop is down')
  expect(describeAlert({ ...alert, state: 'closed' }, undefined)).toBe('A site was down')
  expect(describeAlert({ ...alert, rule: 'server.lost' }, 'Berlin')).toBe('Berlin does not answer')
  expect(describeAlert({ ...alert, rule: 'disk.full' }, 'Berlin')).toBe(
    'The disk of Berlin is almost full',
  )
  expect(describeAlert({ ...alert, rule: 'tunnel.lost' }, undefined)).toBe(
    'The Cloudflare Tunnel is away',
  )
  expect(describeAlert({ ...alert, rule: 'new.rule' }, 'Berlin')).toBe('new.rule: Berlin')
})

test('a duration has at most two parts', () => {
  expect(duration(59_000)).toBe('less than a minute')
  expect(duration(5 * 60_000)).toBe('5 min')
  expect(duration(125 * 60_000)).toBe('2 h 5 min')
  expect(duration((2 * 1440 + 3 * 60 + 9) * 60_000)).toBe('2 d 3 h')
})
