import { expect, test } from 'vitest'
import type { Project, Server, Service } from '../../api/schema'
import { canTake, databasesFirst, inSentence, movableFrom, targetsFor } from './move'

const server = (id: string, team_id: string | null, status = 'online') =>
  ({ id, team_id, status }) as Server

test('a service only goes to another server that its team can use', () => {
  const all = [server('here', 'a'), server('own', 'a'), server('shared', null), server('b', 'b')]
  expect(targetsFor(all, 'here', 'a').map(({ id }) => id)).toEqual(['own', 'shared'])
})

test('only a server that answers can take a service', () => {
  expect(
    ['online', 'ok', 'offline', 'waiting'].map((one) => canTake(server('x', null, one))),
  ).toEqual([true, true, false, false])
})

test("Podnest's own server is named in lower case inside a sentence, others stay as they are", () => {
  expect(['This server', 'Berlin'].map(inSentence)).toEqual(['this server', 'Berlin'])
})

const service = (name: string, of: Partial<Service> = {}) =>
  ({ id: name, name, kind: 'app', server_id: 'here', project_id: 'shop', ...of }) as Service
const projects = ['shop', 'blog', 'empty'].map((id) => ({ id, team_id: 'a' }) as Project)

test('only what belongs to the server and may be moved is offered, by project', () => {
  const all = [
    service('web'),
    service('orders', { kind: 'database' }),
    service('site', { project_id: 'blog' }),
    service('elsewhere', { server_id: 'other', copies_on: ['here'] }),
  ]
  const names = (rights: string[]) =>
    movableFrom('here', all, projects, (right) => rights.includes(right)).map((one) => [
      one.project.id,
      ...one.services.map(({ name }) => name),
    ])
  expect(names(['services.update', 'databases.update'])).toEqual([
    ['shop', 'web', 'orders'],
    ['blog', 'site'],
  ])
  expect(names(['services.update'])).toEqual([
    ['shop', 'web'],
    ['blog', 'site'],
  ])
  expect(names([])).toEqual([])
})

test('databases move first, and the rest keeps its order', () => {
  const all = [service('b'), service('a'), service('orders', { kind: 'database' })]
  expect(databasesFirst(all).map(({ name }) => name)).toEqual(['orders', 'b', 'a'])
})
