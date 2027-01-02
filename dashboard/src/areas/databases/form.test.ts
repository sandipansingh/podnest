import { expect, test } from 'vitest'
import {
  changesAddress,
  editFrom,
  isStopped,
  limitsOf,
  newFrom,
  openFrom,
  optionsText,
  versionFrom,
} from './form'

const form = (values: Record<string, string>) => {
  const data = new FormData()
  for (const [name, value] of Object.entries(values)) data.set(name, value)
  return data
}

test('what is left empty is not sent, so the server picks it', () => {
  const filled = form({
    environment_id: 'env_1',
    name: ' Shop DB ',
    engine: 'postgres',
    version: '',
    username: '',
    database_name: ' ',
    password: '',
    memory_mb: '',
    cores: '',
    image: '',
  })
  expect(newFrom(filled)).toEqual({
    environment_id: 'env_1',
    kind: 'database',
    name: 'Shop DB',
    database: { engine: 'postgres' },
  })
})

test('everything filled in is sent, with cores as thousandths', () => {
  const filled = form({
    environment_id: 'env_1',
    server_id: 'srv_2',
    name: 'Shop DB',
    engine: 'postgres',
    version: '16',
    username: 'shop',
    database_name: 'orders',
    password: ' keeps its spaces ',
    memory_mb: '2048',
    cores: '1.5',
    image: 'postgis/postgis:16-3.5',
  })
  expect(newFrom(filled)).toEqual({
    environment_id: 'env_1',
    server_id: 'srv_2',
    kind: 'database',
    name: 'Shop DB',
    database: {
      engine: 'postgres',
      version: '16',
      username: 'shop',
      database_name: 'orders',
      password: ' keeps its spaces ',
    },
    settings: { memory_mb: 2048, cpu_milli: 1500, image: 'postgis/postgis:16-3.5' },
  })
})

test('limits are read from the settings, whatever they hold', () => {
  const none = { memory_mb: undefined, cpu_milli: undefined, image: undefined, options: undefined }
  expect(limitsOf(null)).toEqual(none)
  expect(limitsOf({ memory_mb: 'much', cpu_milli: null, image: null })).toEqual(none)
  expect(limitsOf({ memory_mb: 1024, cpu_milli: 500, image: 'a:1', stopped: false })).toEqual({
    memory_mb: 1024,
    cpu_milli: 500,
    image: 'a:1',
  })
  expect(limitsOf({ options: { work_mem: '8MB', port: 1 } }).options).toEqual({ work_mem: '8MB' })
  expect(limitsOf({ options: {} }).options).toBeUndefined()
})

test('settings of the program are lines', () => {
  const lines = '# note\n\nmax_connections = 300\nsearch_path="a = b"\nalone\n'
  const options = { max_connections: '300', search_path: '"a = b"', alone: '' }
  const now = { name: 'a', settings: { options: { b: '2', a: '1' } } }
  const edit = (text: string) => editFrom(form({ name: 'a', options: text }), now)
  expect(edit(lines)).toEqual({ settings: { options } })
  // The order says nothing.
  expect(edit('a = 1\nb=2')).toBeUndefined()
  expect(edit(' ')).toEqual({ settings: { options: null } })
  expect(optionsText({ a: '1', b: '2' })).toBe('a = 1\nb = 2')
})

test('only what a person stopped counts as stopped', () => {
  expect(isStopped({ stopped: true })).toBe(true)
  expect(isStopped({ stopped: false })).toBe(false)
  expect(isStopped(null)).toBe(false)
})

test('an edit sends only what is different', () => {
  const now = { name: 'Shop DB', settings: { memory_mb: 1024, cpu_milli: 500, image: 'a:1' } }
  const same = { name: 'Shop DB', memory_mb: '1024', cores: '0.5', image: 'a:1' }
  expect(editFrom(form(same), now)).toBeUndefined()
  expect(editFrom(form({ ...same, name: 'Orders' }), now)).toEqual({ name: 'Orders' })
  // An empty field goes back to the default.
  expect(editFrom(form({ ...same, memory_mb: '2048', cores: '', image: '' }), now)).toEqual({
    settings: { memory_mb: 2048, cpu_milli: null, image: null },
  })
})

test('opening asks for TLS as chosen, and for a free port when none is given', () => {
  expect(openFrom(form({ port: '', tls: 'on' }))).toEqual({
    enabled: true,
    tls: true,
    allowed_addresses: [],
  })
  const some = { port: '15432', allowed_addresses: ' 203.0.113.7\n\n10.0.0.0/8, ::1 ' }
  expect(openFrom(form(some))).toEqual({
    enabled: true,
    port: 15432,
    tls: false,
    allowed_addresses: ['203.0.113.7', '10.0.0.0/8', '::1'],
  })
})

test('an update takes the official image if none is filled in', () => {
  const filled = { version: '18', image: ' ' }
  expect(versionFrom(form(filled), 'sto_1')).toEqual({ version: '18', store_id: 'sto_1' })
  const own = { version: '18', image: 'pgvector/pgvector:pg18' }
  expect(versionFrom(form(own), 'sto_1')).toEqual({ ...own, store_id: 'sto_1' })
})

test('a MongoDB with transactions is a replica set, beside its other settings', () => {
  const options = 'storage.journal.commitIntervalMs = 50'
  const filled = form({ engine: 'mongodb', replica_set: 'on', options })
  expect(newFrom(filled).settings).toEqual({
    options: {
      'storage.journal.commitIntervalMs': '50',
      'replication.replSetName': 'podnest',
    },
  })
})

test('only a save that makes or ends a replica set changes the address', () => {
  const set = { options: { 'replication.replSetName': 'podnest' } }
  const edit = (settings: object) => ({ settings }) as Parameters<typeof changesAddress>[1]
  expect(changesAddress(null, edit(set))).toBe(true)
  expect(changesAddress(null, edit({ options: { 'Replication.ReplSetName': 'podnest' } }))).toBe(
    true,
  )
  expect(changesAddress(set, edit({ options: null }))).toBe(true)
  expect(changesAddress(set, edit({ options: { ...set.options, a: '1' } }))).toBe(false)
  expect(changesAddress(set, edit({ memory_mb: 1024 }))).toBe(false)
  expect(changesAddress(null, edit({ options: { a: '1' } }))).toBe(false)
  expect(changesAddress(set, { name: 'Shop' })).toBe(false)
})
