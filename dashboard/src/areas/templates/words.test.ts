import { expect, test } from 'vitest'
import type { Deploy, Service, Template } from '../../api/schema'
import { markFor } from './marks'
import {
  find,
  groupOf,
  groupsOf,
  memoryText,
  needText,
  partsOf,
  stateOf,
  titleOf,
  valuesOf,
  webAddress,
} from './words'

const template = (name: string, more: Partial<Template> = {}): Template => ({
  slug: name.toLowerCase(),
  name,
  description: '',
  category: 'media',
  tags: [],
  version: '1',
  needs: [],
  ...more,
})

test('the search needs every word, in any place', () => {
  const all = [
    template('Zulu', { description: 'Shares photos' }),
    template('Alpha', { tags: ['Photos', 'share'] }),
    template('Other', { category: 'cms' }),
  ]
  expect(find(all, ' PHOTOS  share', '').map((one) => one.name)).toEqual(['Alpha', 'Zulu'])
  expect(find(all, 'photos nothing', '')).toEqual([])
  expect(find(all, '', 'Websites').map((one) => one.name)).toEqual(['Other'])
  expect(groupsOf(all)).toEqual(['Websites', 'Media'])
})

test('memory is short to read', () => {
  expect([9, 999, 1024, 1552, 4463].map(memoryText)).toEqual([
    '9 MB',
    '999 MB',
    '1 GB',
    '1.5 GB',
    '4.4 GB',
  ])
})

test('a service with the word in its name comes first', () => {
  const all = [
    template('Beszel', { tags: ['uptime'] }),
    template('Uptime Kuma'),
    template('Statping', { description: 'Shows the uptime of sites' }),
  ]
  expect(find(all, 'uptime', '').map((one) => one.name)).toEqual([
    'Uptime Kuma',
    'Beszel',
    'Statping',
  ])
})

test('a category that nobody knows goes to the others', () => {
  expect(groupOf({ category: 'RSS' })).toBe('Media')
  expect(groupOf({ category: 'something new' })).toBe('Other')
  expect(groupOf({})).toBe('Other')
})

test('a Compose file says what it starts', () => {
  const compose = [
    '# From somewhere',
    'services:',
    '  app:',
    '    image: ghcr.io/acme/app:2@sha256:1',
    '    environment:',
    '      image: no',
    '  db:',
    '    image: "postgres:16"',
    'volumes:',
    '  data:',
    '    image: no',
  ].join('\n')
  expect(partsOf(compose)).toEqual([
    { name: 'app', image: 'ghcr.io/acme/app:2@sha256:1', mark: 'app' },
    { name: 'db', image: 'postgres:16', mark: 'postgres' },
  ])
})

test('a mark is found for each way to install a service, and is never dark on black', () => {
  expect(markFor('wordpress-with-mariadb')).toEqual(markFor('wordpress'))
  expect(markFor('ghost')).toEqual({ path: expect.any(String) })
  expect(markFor('grafana')?.hex).toBeDefined()
  expect(markFor('constructor')).toBeUndefined()
})

test('only what differs from the default is sent', () => {
  const asked = [
    { name: 'A', required: true, secret: false },
    { name: 'B', required: false, secret: false, default: 'b' },
    { name: 'C', required: false, secret: false, default: 'c' },
    { name: 'D', required: false, secret: false },
  ]
  const form = new FormData()
  form.set('var A', ' as it is ')
  form.set('var B', 'b')
  form.set('var C', '')
  form.set('var D', '')
  expect(valuesOf(asked, form)).toEqual({ A: ' as it is ', C: '' })
})

test('a link never runs code', () => {
  expect(webAddress('https://example.com')).toBe('https://example.com')
  expect(webAddress('javascript:alert(1)')).toBeUndefined()
  expect(webAddress(null)).toBeUndefined()
})

test('an unknown need is still shown', () => {
  expect(needText('something_new')).toBe('something_new')
})

test('a stopped service says so, but not while it is updated', () => {
  const service = {
    live_deploy_id: '1',
    settings: { template: 'blog', stopped: true },
  } as unknown as Service
  const deploy = (id: string, state: string) => ({ id, state }) as Deploy
  expect(stateOf(service, deploy('1', 'ready')).word).toBe('Stopped')
  expect(stateOf(service, deploy('2', 'starting')).word).toBe('Updating')
})

test('a service on a lost server says so', () => {
  const service = { live_deploy_id: '1', server_lost: true, settings: {} } as unknown as Service
  const deploy = (id: string, state: string) => ({ id, state }) as Deploy
  const lost = { word: 'Server does not answer', look: 'failed' }
  expect(stateOf(service, deploy('1', 'ready'))).toEqual({ ...lost, busy: false })
  expect(stateOf(service, deploy('2', 'starting'))).toEqual({ ...lost, busy: true })
})

test('the state follows the newest deploy and the update', () => {
  const service = (live: string | null, update?: object) =>
    ({ live_deploy_id: live, settings: { template: 'blog', update } }) as Service
  const deploy = (id: string, state: string) => ({ id, state }) as Deploy
  const word = (...all: Parameters<typeof stateOf>) => stateOf(...all).word
  expect(word(service(null), deploy('1', 'queued'))).toBe('Installing')
  expect(word(service(null), deploy('1', 'failed'))).toBe('Not running')
  expect(word(service('1'), deploy('1', 'ready'))).toBe('Running')
  expect(word(service('1', {}), deploy('2', 'starting'))).toBe('Updating')
  expect(word(service('1', {}), deploy('2', 'ready'))).toBe('Updating')
  expect(word(service('1', {}), deploy('2', 'failed'))).toBe('Going back')
  expect(word(service('1'), deploy('2', 'failed'))).toBe('Running')
  expect(word(service('1'), deploy('2', 'canceled'))).toBe('Running')
})

test('an install or update says what it did, as far as that is known', () => {
  const deploy = (more: Partial<Deploy>) => ({ number: 2, trigger: 'manual', ...more }) as Deploy
  expect(titleOf(deploy({ number: 1, live: true }), '5')).toBe('First install')
  expect(titleOf(deploy({ live: true }), '6')).toBe('Version 6')
  expect(titleOf(deploy({ live: false }), '6')).toBe('Started by a person')
})
