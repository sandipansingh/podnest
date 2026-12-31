import { expect, test } from 'vitest'
import type { Server, ServiceServer } from '../../api/schema'
import { canAdd, copies, stateOn } from './servers'

const server = (id: string, more: Partial<Server> = {}): Server => ({
  id,
  name: id,
  kind: 'ssh',
  status: 'online',
  roles: ['run'],
  builds_at_once: 1,
  ...more,
})

const at = (server_id: string, more: Partial<ServiceServer> = {}): ServiceServer => ({
  server_id,
  name: server_id,
  own: false,
  state: 'running',
  ...more,
})

const own = at('main', { own: true, state: null })

test('only servers that work and have no copy yet can be added', () => {
  const servers = [
    server('main'),
    server('paris'),
    server('delhi'),
    server('lost', { status: 'offline' }),
    server('new', { status: 'waiting' }),
    server('podnest', { kind: 'local' }),
  ]
  expect(canAdd(servers, [own, at('paris')]).map(({ id }) => id)).toEqual(['delhi'])
})

test('the main server is not a copy', () => {
  expect(copies([own, at('paris'), at('delhi')])).toEqual(['paris', 'delhi'])
})

test('a copy has its own state, and the main server that of the server', () => {
  expect(stateOn(at('paris'), [])?.word).toBe('Running')
  expect(stateOn(at('paris', { state: 'away' }), [server('paris')])?.word).toBe('Away')
  expect(stateOn(at('paris', { state: 'stopped' }), [])?.word).toBe('Stopped')
  expect(stateOn(own, [server('main', { status: 'offline' })])?.word).toBe('Offline')
  // Somebody who may not see servers.
  expect(stateOn(own, [])).toBeUndefined()
})
