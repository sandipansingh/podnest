import { expect, test } from 'vitest'
import { limitsOf, setupOf, stateOf } from './setup'

const form = (values: Record<string, string>) => new Map(Object.entries(values))
const entered = (values: Record<string, string>) => ({
  get: (name: string) => form(values).get(name) ?? null,
})

test('the form becomes a setup, with CPUs in thousandths', () => {
  const setup = setupOf(
    entered({ connection_id: 'con_1', repo: ' acme/shop ', at_once: '3', cpu: '1.5' }),
  )
  expect(setup).toEqual({
    connection_id: 'con_1',
    repo: 'acme/shop',
    label: 'podnest',
    server_id: 'srv_local',
    at_once: 3,
    memory_mb: 2048,
    cpu_milli: 1500,
  })
})

test('a field that is not shown keeps what was saved', () => {
  const saved = {
    connection_id: 'con_1',
    repo: 'acme/shop',
    label: 'big',
    server_id: 'srv_2',
    at_once: 2,
    memory_mb: 4096,
    cpu_milli: 500,
  }
  expect(setupOf(entered({ repo: 'acme/site' }), saved)).toEqual({ ...saved, repo: 'acme/site' })
})

test('a problem is told before running jobs', () => {
  expect(stateOf({ problem: 'GitHub said no.', running: 1 }).look).toBe('failed')
  expect(stateOf({ problem: null, running: 2 }).word).toBe('2 jobs running')
  expect(stateOf({ running: 1 }).word).toBe('1 job running')
  expect(stateOf({ running: 0 }).look).toBe('live')
})

test('limits are short', () => {
  expect(limitsOf({ memory_mb: 2048, cpu_milli: 1000 })).toBe('2 GB, 1 CPU')
  expect(limitsOf({ memory_mb: 512, cpu_milli: 1500 })).toBe('512 MB, 1.5 CPUs')
})
