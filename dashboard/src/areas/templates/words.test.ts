import { expect, test } from 'vitest'
import type { Deploy, Service, Template } from '../../api/schema'
import { categoriesOf, find, needText, stateOf, valuesOf, webAddress } from './words'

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
  expect(find(all, '', 'cms').map((one) => one.name)).toEqual(['Other'])
  expect(categoriesOf(all)).toEqual(['cms', 'media'])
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
