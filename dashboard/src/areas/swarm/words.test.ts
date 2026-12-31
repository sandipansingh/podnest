import { expect, test } from 'vitest'
import type { Swarm } from '../../api/schema'
import { copiesOn, waitsFor } from './words'

const server = (change: Partial<Swarm['servers'][number]>) => ({
  id: 'srv_1',
  name: 'One',
  answers: true,
  copies: [],
  ...change,
})

test('says how many copies work on a server', () => {
  const copy = (service: string, state: 'running' | 'failed') => ({ service, state })
  const copies = [copy('web', 'running'), copy('web', 'running'), copy('job', 'failed')]
  expect(copiesOn(server({ copies }))).toBe('2 web')
  expect(copiesOn(server({}))).toBe('Nothing runs here')
  expect(copiesOn(server({ answers: false }))).toBe('Does not answer')
})

test('says what the next deploy does', () => {
  const of = (on: boolean, servers: Swarm['servers']) => waitsFor({ available: true, on, servers })
  expect(of(true, [])).toContain('puts it on')
  expect(of(false, [server({})])).toContain('takes it off')
  expect(of(true, [server({})])).toBeUndefined()
  expect(of(false, [])).toBeUndefined()
})
