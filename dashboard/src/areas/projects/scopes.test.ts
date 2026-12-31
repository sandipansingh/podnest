import { expect, test } from 'vitest'
import type { EnvVar, ScopeType } from '../../api/schema'
import { isReplaced } from './scopes'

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
