import { expect, test } from 'vitest'
import type { Server } from '../../api/schema'
import { choicesFor } from './server-choice'

const server = (id: string, more: Partial<Server> = {}): Server =>
  ({ id, name: id, kind: 'ssh', status: 'online', roles: ['run'], ...more }) as Server

const own = server('srv_local', { name: 'This server', kind: 'local', status: 'ok' })

test("Podnest's own server comes first, because it is the default", () => {
  const all = [server('srv_a'), own]
  expect(choicesFor(all, 'team_1').map(({ id }) => id)).toEqual(['srv_local', 'srv_a'])
})

test('a server of another team is left out', () => {
  const all = [own, server('srv_a', { team_id: 'team_1' }), server('srv_b', { team_id: 'team_2' })]
  expect(choicesFor(all, 'team_1').map(({ id }) => id)).toEqual(['srv_local', 'srv_a'])
})

test('a server that cannot take anything now is there, but cannot be chosen', () => {
  const all = [own, server('srv_a', { status: 'offline' }), server('srv_b', { status: 'waiting' })]
  expect(choicesFor(all, 'team_1')).toEqual([
    { id: 'srv_local', label: 'This server', own: true, off: false },
    { id: 'srv_a', label: 'srv_a (offline)', own: false, off: true },
    { id: 'srv_b', label: 'srv_b (not checked)', own: false, off: true },
  ])
})

test('a server that only builds is not offered', () => {
  const all = [{ ...own, roles: ['build'] }, server('srv_a'), server('srv_b', { roles: ['build'] })]
  expect(choicesFor(all, 'team_1').map(({ id }) => id)).toEqual(['srv_a'])
})
