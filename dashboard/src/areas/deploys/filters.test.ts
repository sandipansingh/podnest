import { expect, test } from 'vitest'
import { filtersOf, searchOf } from './filters'

test('the address keeps the filters', () => {
  const filters = { project_id: 'prj_1', server_id: 'srv_1', state: 'failed' } as const
  expect(searchOf(filters)).toEqual({ project: 'prj_1', server: 'srv_1', state: 'failed' })
  expect(filtersOf(searchOf(filters))).toEqual(filters)
  expect(searchOf({})).toEqual({})
})

test('what is no filter is left out', () => {
  expect(filtersOf({ project: '', server: 7, state: 'odd', other: 'x' })).toEqual({})
})
