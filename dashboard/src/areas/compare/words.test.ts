import { expect, test } from 'vitest'
import type { Comparison, Difference, Environment } from '../../api/schema'
import { nameOf, notCompared, noteOf, pairOf, sorted, valueOf } from './words'

const names = { here: 'production', there: 'staging' }
const difference = (change: Partial<Difference>): Difference => ({
  kind: 'setting',
  name: 'memory_mb',
  state: 'different',
  here: null,
  there: null,
  ...change,
})

test('a difference is said in words', () => {
  const memory = difference({ here: 512, there: 256 })
  expect([nameOf(memory), valueOf(memory, 512), noteOf(memory, names)]).toEqual([
    'Memory in MB',
    '512',
    undefined,
  ])
  const cores = difference({ name: 'cpu_milli', here: 500 })
  expect([valueOf(cores, 500), valueOf(cores, null)]).toEqual(['0.5', 'Nothing'])
  const env = { kind: 'env_var', name: 'version' } as const
  expect(nameOf(env)).toBe('version')
  expect(noteOf(difference({ ...env, state: 'only_there' }), names)).toBe('Only in staging')
  expect(noteOf(difference(env), names)).toMatch(/^Different/)
})

test('secrets are named and never called the same', () => {
  expect(notCompared([])).toBeUndefined()
  const text = notCompared([
    { kind: 'env_var', name: 'KEY' },
    { kind: 'file', name: 'dockerfile' },
  ])
  expect(text).toMatch(/KEY, Dockerfile\.$/)
  expect(text).not.toMatch(/same|different/)
})

test('services are sorted by what there is to say', () => {
  const service = (name: string, here: boolean, there: boolean, differences: Difference[] = []) =>
    ({
      name,
      kind: 'app',
      here_id: here ? `${name}1` : null,
      there_id: there ? `${name}2` : null,
      differences,
      not_compared: [],
    }) as Comparison['services'][number]
  const all = sorted([
    service('a', true, false),
    service('b', false, true),
    service('c', true, true),
    service('d', true, true, [difference({})]),
  ])
  const found = Object.entries(all).map(([at, some]) => `${at} ${some.map(({ name }) => name)}`)
  expect(found).toEqual(['onlyHere a', 'onlyThere b', 'different d', 'same c'])
})

test('production stands beside another one, and never beside itself', () => {
  const all = ['staging', 'production', 'test'].map(
    (id) => ({ id, name: id, kind: id === 'production' ? id : 'standard' }) as Environment,
  )
  const ids = (here?: string, there?: string, some = all) => {
    const pair = pairOf(some, here, there)
    return pair && [pair.here.id, pair.there.id]
  }
  expect(ids()).toEqual(['production', 'staging'])
  expect(ids('staging', 'test')).toEqual(['staging', 'test'])
  expect(ids('staging', 'staging')).toEqual(['staging', 'production'])
  expect(ids('gone')).toEqual(['production', 'staging'])
  expect(ids(undefined, undefined, all.slice(0, 1))).toBeUndefined()
})
