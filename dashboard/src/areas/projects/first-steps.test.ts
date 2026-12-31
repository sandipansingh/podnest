import { expect, test } from 'vitest'
import { isFinished, type Known, stepsOf } from './first-steps'

const nothing: Known = {
  servers: [],
  connections: [],
  projects: [],
  apps: [],
  domains: 0,
  plans: 0,
}
const all: Known = {
  servers: [{ id: 'srv_local' }, { id: 'srv_1' }],
  connections: [{ kind: 'git' }],
  projects: [{ id: 'p' }],
  apps: [{ id: 'a', project_id: 'p' }],
  domains: 1,
  plans: 1,
}
const done = (known: Known) =>
  stepsOf(known)
    .filter((step) => step.done)
    .map(({ title }) => title)

test('nothing is done at the start, and the first app begins with a project', () => {
  expect(done(nothing)).toEqual([])
  expect(stepsOf(nothing).map(({ to }) => to)).toEqual([
    '/connect',
    '/projects/new',
    '/domains',
    '/backups',
    '/servers/new',
  ])
})

test('a step leads to the project or app that is there already', () => {
  const some = { ...nothing, projects: [{ id: 'p' }], apps: [{ id: 'a', project_id: 'p' }] }
  expect(stepsOf({ ...some, apps: [] })[1]!.to).toBe('/projects/p/new-app')
  expect(stepsOf(some)[2]!.to).toBe('/projects/p/apps/a/domains')
})

test('only a connection to a Git host counts', () => {
  expect(done({ ...nothing, connections: [{ kind: 'dns' }] })).toEqual([])
  expect(done({ ...nothing, connections: [{ kind: 'git' }] })).toEqual(['Connect GitHub'])
})

test('everything can be done', () => {
  expect(done(all)).toHaveLength(5)
})

test('the server that Podnest itself runs on is not one that somebody added', () => {
  expect(done({ ...nothing, servers: [{ id: 'srv_local' }] })).toEqual([])
  expect(done({ ...nothing, servers: [{ id: 'srv_local' }, { id: 'srv_1' }] })).toEqual([
    'Add another server',
  ])
})

test('one server is enough to be finished', () => {
  const without = stepsOf({ ...all, servers: [{ id: 'srv_local' }] })
  expect(isFinished(without)).toBe(true)
  expect(isFinished(stepsOf({ ...all, plans: 0 }))).toBe(false)
})
