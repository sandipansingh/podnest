import { expect, test } from 'vitest'
import type { MapService } from '../../api/schema'
import { stateOf } from '../domains/domain'
import { filter, places, statusOf } from './facts'
import { domain, map, service } from './fixtures'

const shop = map({
  services: [
    service('web'),
    service('db', { kind: 'database', engine: 'postgres' }),
    service('test', { environment_id: 'staging' }),
    service('stack', { kind: 'compose' }),
  ],
  domains: [domain('shop.example.com', 'web'), domain('shop.example.com', 'test', '/test')],
  links: [
    { from: 'web', to: 'db', env_vars: ['DATABASE_URL', 'PGHOST'] },
    { from: 'test', to: 'web', env_vars: ['API'] },
  ],
})

const all = places('prj', shop)
const find = (id: string) => all.flatMap((place) => place.items).find((item) => item.id === id)!

test('each environment has its own services', () => {
  expect(all.map((place) => [place.name, place.items.map((item) => item.id)])).toEqual([
    ['Production', ['web', 'db', 'stack']],
    ['Staging', ['test']],
  ])
})

test('a connection is told from both sides, with the env vars that make it', () => {
  expect(find('web').uses).toEqual([
    { id: 'db', name: 'db', envVars: ['DATABASE_URL', 'PGHOST'], elsewhere: undefined },
  ])
  expect(find('db').usedBy.map((one) => one.id)).toEqual(['web'])
})

test('a connection to another environment names it', () => {
  expect(find('test').uses[0]?.elsewhere).toBe('Production')
  expect(find('web').usedBy[0]?.elsewhere).toBe('Staging')
})

test('each item opens its own screen', () => {
  expect(find('web').to).toBe('/projects/prj/apps/web')
  expect(find('db').to).toBe('/databases/db')
  expect(find('stack').to).toBe('/compose/stack')
})

test('a domain shows its path only if it has one', () => {
  expect(find('web').domains.map((one) => one.name)).toEqual(['shop.example.com'])
  expect(find('test').domains.map((one) => one.name)).toEqual(['shop.example.com/test'])
})

test('the state of a domain has the words of the domain screens', () => {
  const waiting = { ...domain('a.example.com', 'web'), status: 'live' }
  const [place] = places('prj', map({ services: [service('web')], domains: [waiting] }))
  expect(place?.items[0]?.domains[0]?.status).toBe(stateOf('live').word)
})

test('a link to something that is not there is dropped', () => {
  const [place] = places(
    'prj',
    map({
      services: [service('web')],
      links: [{ from: 'web', to: 'gone', env_vars: ['X'] }],
    }),
  )
  expect(place?.items[0]?.uses).toEqual([])
})

test('the state says what visitors see and how the last deploy went', () => {
  const word = (more: Partial<MapService>) => statusOf(service('web', more))?.word
  const last = (state: 'ready' | 'failed' | 'building' | 'canceled') => ({ id: 'dep', state })
  expect(word({})).toBe('Not deployed')
  expect(word({ live: true, last_deploy: last('ready') })).toBe('Live')
  expect(word({ live: true, last_deploy: last('canceled') })).toBe('Live')
  expect(word({ live: false, last_deploy: last('ready') })).toBe('Not live')
  expect(word({ live: true, last_deploy: last('building') })).toBe('Live, building')
  expect(word({ live: false, last_deploy: last('building') })).toBe('Building')
  expect(word({ live: true, last_deploy: last('failed') })).toBe('Live, deploy failed')
  expect(word({ live: false, last_deploy: last('failed') })).toBe('Failed')
})

test('a live version that is stopped or does not answer is not "Live"', () => {
  const say = (more: Partial<MapService>, state: 'ready' | 'failed' | 'building' = 'ready') =>
    statusOf(service('web', { live: true, last_deploy: { id: 'dep', state }, ...more }))
  expect(say({ stopped: true })).toEqual({ word: 'Stopped', look: 'asleep' })
  expect(say({ stopped: true }, 'failed')?.word).toBe('Stopped')
  expect(say({ stopped: true }, 'building')?.word).toBe('Building')
  expect(say({ crashing: true })).toEqual({ word: 'Crashing', look: 'failed' })
  expect(say({ crashing: true }, 'building')?.word).toBe('Live, building')
  expect(say({ server_lost: true }, 'building')).toEqual({
    word: 'Server does not answer',
    look: 'failed',
  })
  expect(say({ server_lost: true, stopped: true })?.word).toBe('Stopped')
})

test('nothing is said about the state of what has no deploys', () => {
  expect(statusOf(service('db', { kind: 'database' }))).toBeUndefined()
  // It is gone with its server, unless a person stopped it.
  const lost = { kind: 'database', server_lost: true } as const
  expect(statusOf(service('db', lost))?.word).toBe('Server does not answer')
  expect(statusOf(service('db', { ...lost, stopped: true }))).toBeUndefined()
})

test('a Compose project says that it was never deployed, as an app does', () => {
  expect(statusOf(service('stack', { kind: 'compose' }))?.word).toBe('Not deployed')
})

test('a search keeps what matches and what is connected to it', () => {
  const { items } = all[0]!
  const ids = (text: string) => filter(items, text).map((item) => item.id)
  expect(ids('POSTGRES')).toEqual(['web', 'db'])
  expect(ids('nothing like it')).toEqual([])
  expect(filter(items, '  ')).toBe(items)
})

test('a one-click service leads to its own page', () => {
  const [place] = places('prj', map({ services: [service('n8n', { kind: 'template' })] }))
  expect(place!.items[0]!.to).toBe('/templates/installed/n8n')
})
