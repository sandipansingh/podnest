import { expect, test } from 'vitest'
import { fileName, placesFor, readFile, warningsOf } from './plan'

test('the warnings of a look first are read', () => {
  const change = { before: null, after: {}, warnings: ['Own domains stay with the original.'] }
  expect(warningsOf({ change })).toEqual(['Own domains stay with the original.'])
  expect(warningsOf({ id: 'prj_1', audit_event_id: 'evt_1' })).toEqual([])
  expect(warningsOf(undefined)).toEqual([])
})

test('places are named by project and environment, without those one may not use', () => {
  const projects = [
    { id: 'prj_1', name: 'Shop', team_id: 'team_1' },
    { id: 'prj_2', name: 'Blog', team_id: 'team_1' },
    { id: 'prj_3', name: 'Other', team_id: 'team_2' },
  ]
  const environments = [
    { id: 'env_1', name: 'production', project_id: 'prj_1', kind: 'production' as const },
    { id: 'env_2', name: 'staging', project_id: 'prj_1', kind: 'standard' as const },
    { id: 'env_3', name: 'pr-7', project_id: 'prj_1', kind: 'preview' as const },
    { id: 'env_4', name: 'production', project_id: 'prj_2', kind: 'production' as const },
    { id: 'env_5', name: 'production', project_id: 'prj_3', kind: 'production' as const },
  ]
  const all = placesFor('team_1', projects, environments, () => true)
  expect(all).toEqual([
    { id: 'env_4', project_id: 'prj_2', label: 'Blog / production' },
    { id: 'env_1', project_id: 'prj_1', label: 'Shop / production' },
    { id: 'env_2', project_id: 'prj_1', label: 'Shop / staging' },
  ])
  const some = placesFor('team_1', projects, environments, (p) => p.project_id === 'prj_2')
  expect(some.map((place) => place.id)).toEqual(['env_4'])
})

test('only a file that Podnest wrote is taken', () => {
  const file = { podnest: 1, name: 'Shop', environments: [] }
  expect(readFile(JSON.stringify(file))).toEqual(file)
  for (const text of ['', 'services:\n  web:', '[]', 'null', '{"name":"Shop"}', '{"podnest":1}']) {
    expect(() => readFile(text), text).toThrow('This is not a project that Podnest exported.')
  }
})

test('the file is named after the project', () => {
  expect(fileName('My Shop')).toBe('my-shop.podnest.json')
  expect(fileName('../Büro: 2')).toBe('b-ro-2.podnest.json')
  expect(fileName('店')).toBe('project.podnest.json')
})
