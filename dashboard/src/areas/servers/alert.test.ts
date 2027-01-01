import { expect, test } from 'vitest'
import type { Alert } from '../../api/schema'
import {
  WORKED,
  choiceOf,
  describeAlert,
  describeEvents,
  duration,
  eventsOf,
  eventsToTick,
} from './alert'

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

  // Not even "everything" holds this one, so it is a choice of its own.
  expect(choiceOf(['*', WORKED])).toBe('all')
  expect(choiceOf([WORKED])).toBe('some')
  expect(eventsToTick([WORKED]).some(({ event }) => event === WORKED)).toBe(false)
})

test('an event that a script has set can still be ticked', () => {
  const events = eventsToTick(['site.*', 'deploy.failed', 'cron.failed', '*']).map(
    ({ event }) => event,
  )
  expect(events).toEqual([
    'site.*',
    'app.*',
    'backup.*',
    'deploy.*',
    'server.*',
    'disk.*',
    'tunnel.*',
    'cron.*',
    'domain.*',
    'deploy.failed',
    'cron.failed',
  ])
})

test('what a place gets is one line', () => {
  expect(describeEvents(['*'])).toBe('Gets everything')
  expect(describeEvents([])).toBe('Paused, gets nothing')
  expect(describeEvents(['*', WORKED])).toBe('Gets everything, also when a deploy worked')
  expect(describeEvents(['site.*', WORKED])).toBe('Gets: A site is down, or back; A deploy worked')
  expect(describeEvents(['site.*', 'deploy.failed'])).toBe(
    'Gets: A site is down, or back; deploy.failed',
  )
})

test('an alert says what is wrong, also when the name is not known', () => {
  expect(describeAlert(alert, 'Shop')).toBe('Shop is down')
  expect(describeAlert({ ...alert, state: 'closed' }, undefined)).toBe('A site was down')
  expect(describeAlert({ ...alert, rule: 'server.lost' }, 'Berlin')).toBe('Berlin does not answer')
  const front = { ...alert, rule: 'server.front_down' }
  expect(describeAlert(front, 'Berlin')).toBe('Nobody can open the sites on Berlin')
  expect(describeAlert({ ...front, state: 'closed' }, undefined)).toBe(
    'Nobody could open the sites on a server',
  )
  expect(describeAlert({ ...alert, rule: 'disk.full' }, 'Berlin')).toBe(
    'The disk of Berlin is almost full',
  )
  expect(describeAlert({ ...alert, rule: 'server.updates_wait' }, 'Berlin')).toBe(
    'Security updates for Berlin wait for days',
  )
  expect(
    describeAlert({ ...alert, rule: 'server.restart_waits', state: 'closed' }, undefined),
  ).toBe('A server needed a restart')
  expect(describeAlert({ ...alert, rule: 'tunnel.lost' }, undefined)).toBe(
    'The Cloudflare Tunnel is away',
  )
  expect(describeAlert({ ...alert, rule: 'app.crashing' }, 'Shop')).toBe('Shop keeps crashing')
  expect(describeAlert({ ...alert, rule: 'app.restarted' }, 'Shop')).toBe(
    'Shop hung and was restarted',
  )
  expect(describeAlert({ ...alert, rule: 'app.unresponsive' }, 'Shop')).toBe(
    'Shop does not answer, and restarts do not help',
  )
  expect(describeAlert({ ...alert, rule: 'app.disk_almost' }, 'Shop')).toBe(
    'Shop almost reached its disk space',
  )
  expect(describeAlert({ ...alert, rule: 'app.disk_reached' }, 'Shop')).toBe(
    'Shop uses too much disk space',
  )
  expect(describeAlert({ ...alert, rule: 'app.disk_reached', state: 'closed' }, undefined)).toBe(
    'An app used too much disk space',
  )
  const backup = { ...alert, rule: 'backup.failed' }
  expect(describeAlert({ ...backup, service_id: 'svc_1' }, 'Shop')).toBe('The backup of Shop fails')
  expect(describeAlert(backup, undefined)).toBe('The backup of Podnest itself fails')
  expect(describeAlert({ ...backup, rule: 'backup.failed:db' }, 'Shop')).toBe(
    'The backup of db in Shop fails',
  )
  expect(describeAlert({ ...backup, rule: 'backup.failed:db:bpl_1' }, 'Shop')).toBe(
    'The backup of db in Shop fails',
  )
  expect(describeAlert({ ...backup, rule: 'backup.shrunk::bpl_1' }, 'Shop')).toBe(
    'The backup of Shop is much smaller than usual',
  )
  expect(describeAlert({ ...backup, rule: 'backup.failed::bpl_1' }, 'Shop')).toBe(
    'The backup of Shop fails',
  )
  const cron = { ...alert, rule: 'cron.failed:crn_1' }
  expect(describeAlert(cron, 'Shop')).toBe('A scheduled job of Shop fails')
  expect(describeAlert({ ...cron, state: 'closed' }, undefined)).toBe('A scheduled job failed')
  expect(describeAlert({ ...alert, rule: 'new.rule' }, 'Berlin')).toBe('new.rule: Berlin')
})

test('an alert says what runs out', () => {
  const said = (rule: string, name?: string, state: Alert['state'] = 'open') =>
    describeAlert({ ...alert, rule, state }, name)
  expect(said('server.memory_high', 'Berlin')).toBe('Berlin runs out of memory')
  expect(said('server.cpu_high', 'Berlin', 'closed')).toBe('Berlin ran out of processor time')
  expect(said('server.cpu_high')).toBe('A server runs out of processor time')
  expect(said('server.dashboard_certificate')).toBe('The dashboard gets no new certificate')
  expect(said('server.star_certificate', 'Berlin', 'closed')).toBe(
    'The certificate of the apps domain was not renewed',
  )
  expect(said('server.apps_certificate', 'Berlin')).toBe('Apps on Berlin get no new certificate')
  expect(said('app.memory_high', 'Shop')).toBe('Shop runs out of memory')
  expect(said('app.cpu_high', undefined, 'closed')).toBe('An app ran out of processor time')
})

test('an alert about a registration names the domain', () => {
  const ending = { rule: 'registration.ending:shop.com', service_id: 'svc_1' } as Alert
  expect(describeAlert(ending, 'Shop')).toBe('The domain shop.com must be renewed')
})

test('an alert about a domain names it', () => {
  const said = (rule: string, name?: string, state: Alert['state'] = 'open') =>
    describeAlert({ ...alert, rule, state }, name)
  expect(said('domain.away:shop.com', 'Shop')).toBe('shop.com does not lead here as it should')
  expect(said('domain.away:shop.com', 'Shop', 'closed')).toBe('shop.com did not lead here')
  expect(said('domain.no_certificate:shop.com', 'Shop')).toBe('shop.com has no certificate')
  expect(said('domain.not_renewed:shop.com', 'Shop')).toBe('shop.com gets no new certificate')
  expect(said('domain.certificate_ending:crt_1', 'Shop')).toBe('A certificate of Shop ends soon')
  expect(said('domain.certificate_last_days:crt_1', undefined, 'closed')).toBe(
    'A certificate almost ended',
  )
})

test('a duration has at most two parts', () => {
  expect(duration(59_000)).toBe('less than a minute')
  expect(duration(5 * 60_000)).toBe('5 min')
  expect(duration(125 * 60_000)).toBe('2 h 5 min')
  expect(duration((2 * 1440 + 3 * 60 + 9) * 60_000)).toBe('2 d 3 h')
})
