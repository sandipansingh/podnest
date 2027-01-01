import { expect, test } from 'vitest'
import type { EnvVar, ScopeType } from '../../api/schema'
import { changeOf, isReplaced } from './scopes'

const item = (name: string, scope_type: ScopeType): EnvVar => ({
  id: `${scope_type} ${name}`,
  name,
  scope_type,
  scope_id: 'x',
  secret: true,
  build_time: true,
})

test('the closest env var with a name counts', () => {
  const all = [item('A', 'team'), item('A', 'project'), item('A', 'service'), item('B', 'team')]
  expect(all.filter((one) => isReplaced(one, all)).map(({ id }) => id)).toEqual([
    'team A',
    'project A',
  ])
})

test('only what is different is sent, and an empty value keeps a secret', () => {
  const secret = item('A', 'service')
  expect(changeOf(secret, { value: '', build_time: true })).toBeUndefined()
  expect(changeOf(secret, { value: '', build_time: false })).toEqual({ build_time: false })
  expect(changeOf(secret, { value: ' new', build_time: true })).toEqual({ value: ' new' })

  const plain = { ...secret, secret: false, value: 'hello' }
  expect(changeOf(plain, { value: 'hello', build_time: true })).toBeUndefined()
  expect(changeOf(plain, { value: '', build_time: true })).toEqual({ value: '' })
})

test('a value moves into a secret store and back', () => {
  const store = { connection_id: 'con_1', path: 'shop#A' }
  const typed = item('A', 'service')
  expect(changeOf(typed, { store, build_time: true })).toEqual({ store })

  const kept = { ...typed, store }
  expect(changeOf(kept, { store: { ...store }, build_time: true })).toBeUndefined()
  expect(changeOf(kept, { store, build_time: false })).toEqual({ build_time: false })
  const other = { ...store, path: 'shop#B' }
  expect(changeOf(kept, { store: other, build_time: true })).toEqual({ store: other })
  // Here an empty value is not "keep it", because nothing was typed before.
  expect(changeOf(kept, { value: '', build_time: true })).toEqual({ value: '' })
})

test('a typed value takes the place of a database', () => {
  const database = { database_id: 'svc_1', part: 'host' as const }
  const kept = { ...item('A', 'service'), database, value: null, secret: false }
  expect(changeOf(kept, { value: '', build_time: true })).toEqual({ value: '' })
})
