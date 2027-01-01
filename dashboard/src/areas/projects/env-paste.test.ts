import { expect, test } from 'vitest'
import type { EnvVar } from '../../api/schema'
import { comparePaste } from './env-paste'

const old = (name: string, more: Partial<EnvVar>): EnvVar => ({
  id: name,
  name,
  scope_id: 'svc_1',
  scope_type: 'service',
  secret: false,
  build_time: true,
  ...more,
})

test('an updated file is compared with what is there', () => {
  const there = [
    old('OPEN', { value: '1' }),
    old('OTHER', { value: '1' }),
    old('HIDDEN', { secret: true }),
    old('STORE', { secret: true, store: { connection_id: 'con_1', path: 'a' } }),
    old('GONE', { value: 'x' }),
  ]
  const pasted = ['OPEN=1', 'OTHER=2', 'HIDDEN=1', 'STORE=1', 'NEW=1'].map((line) => {
    const [name = '', value = ''] = line.split('=')
    return { name, value }
  })
  const found = Object.entries(comparePaste(pasted, there))
  expect(found.map(([what, all]) => [what, all.map(({ name }) => name)])).toEqual([
    ['added', ['NEW']],
    ['replaced', ['OTHER', 'HIDDEN']],
    ['same', ['OPEN']],
    ['kept', ['STORE']],
  ])
})
