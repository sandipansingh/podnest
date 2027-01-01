import { expect, test } from 'vitest'
import type { Project, Service } from '../../api/schema'
import { inOrder, readView } from './order'

// As the API gives them: oldest first.
const projects = [
  { id: 'prj_1', name: 'shop 10' },
  { id: 'prj_2', name: 'Blog' },
  { id: 'prj_3', name: 'Shop 9' },
] as Project[]
const service = (project_id: string, live_deploy_id: string | null) =>
  ({ project_id, live_deploy_id }) as Service
const services = [
  service('prj_1', 'dep_01c'),
  service('prj_2', 'dep_01a'),
  service('prj_2', 'dep_01d'),
  service('prj_3', null),
]
const ids = (view: Parameters<typeof inOrder>[2]) =>
  inOrder(projects, services, view).map(({ id }) => id)

test('projects are sorted by age, name or their last deploy', () => {
  expect(ids({ order: 'oldest', pins: [] })).toEqual(['prj_1', 'prj_2', 'prj_3'])
  expect(ids({ order: 'newest', pins: [] })).toEqual(['prj_3', 'prj_2', 'prj_1'])
  expect(ids({ order: 'name', pins: [] })).toEqual(['prj_2', 'prj_3', 'prj_1'])
  expect(ids({ order: 'deployed', pins: [] })).toEqual(['prj_2', 'prj_1', 'prj_3'])
})

test('pinned projects come first, in the same order', () => {
  expect(ids({ order: 'name', pins: ['prj_1', 'prj_gone'] })).toEqual(['prj_1', 'prj_2', 'prj_3'])
  expect(ids({ order: 'newest', pins: ['prj_1', 'prj_2'] })).toEqual(['prj_2', 'prj_1', 'prj_3'])
})

test('what the browser kept is read, and anything odd is the usual order', () => {
  const view = { order: 'name', pins: ['prj_1'] }
  expect(readView(JSON.stringify(view))).toEqual(view)
  const usual = { order: 'oldest', pins: [] }
  for (const odd of [null, '', 'x', 'null', '[]', '{"order":"size","pins":"prj_1"}']) {
    expect(readView(odd), String(odd)).toEqual(usual)
  }
})
