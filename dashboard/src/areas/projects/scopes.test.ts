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
