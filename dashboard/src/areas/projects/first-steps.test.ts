import { expect, test } from 'vitest'
import { type Known, stepsOf } from './first-steps'

const nothing: Known = { servers: 0, connections: [], projects: [], apps: [], domains: 0, plans: 0 }
const done = (known: Known) =>
  stepsOf(known)
    .filter((step) => step.done)
    .map(({ title }) => title)

test('nothing is done at the start, and the first app begins with a project', () => {
  expect(done(nothing)).toEqual([])
  expect(stepsOf(nothing).map(({ to }) => to)).toEqual([
    '/servers/new',
    '/connect',
    '/projects/new',
    '/domains',
    '/backups',
  ])
})

test('a step leads to the project or app that is there already', () => {
  const some = { ...nothing, projects: [{ id: 'p' }], apps: [{ id: 'a', project_id: 'p' }] }
  expect(stepsOf({ ...some, apps: [] })[2]!.to).toBe('/projects/p/new-app')
  expect(stepsOf(some)[3]!.to).toBe('/projects/p/apps/a/domains')
})

test('only a connection to a Git host counts', () => {
  expect(done({ ...nothing, connections: [{ kind: 'dns' }] })).toEqual([])
  expect(done({ ...nothing, connections: [{ kind: 'git' }] })).toEqual(['Connect GitHub'])
})

test('everything can be done', () => {
  const all: Known = {
    servers: 1,
    connections: [{ kind: 'git' }],
    projects: [{ id: 'p' }],
    apps: [{ id: 'a', project_id: 'p' }],
    domains: 1,
    plans: 1,
  }
  expect(done(all)).toHaveLength(5)
})
