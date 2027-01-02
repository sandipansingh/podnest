import { expect, test } from 'vitest'
import type { PendingChange, PendingChanges } from '../../api/schema'
import { gapsOf, lineOf, nameOf, noteOf, valueOf, whoOf } from './words'

const change = (more: Partial<PendingChange> = {}): PendingChange => ({
  kind: 'setting',
  name: 'port',
  change: 'changed',
  before: 3000,
  after: 4000,
  secret: false,
  by: null,
  ...more,
})

const all = (more: Partial<PendingChanges> = {}): PendingChanges => ({
  live_deploy_id: 'dep_1',
  changes: [change()],
  hidden: 0,
  not_compared: [],
  complete: true,
  on_its_way: false,
  without_build: false,
  ...more,
})

const app = { auto_deploy_paused_at: null }

test('the line counts what waits, also what is hidden', () => {
  expect(lineOf(all({ changes: [] }), app)).toBeUndefined()
  expect(lineOf(all(), app)).toEqual({ text: '1 change waits for the next deploy', deploy: true })
  expect(lineOf(all({ hidden: 2 }), app)?.text).toBe('3 changes wait for the next deploy')
})

test('no deploy is offered where it would not help', () => {
  expect(lineOf(all({ on_its_way: true }), app)).toEqual({
    text: '1 change is on the way',
    deploy: false,
  })
  expect(lineOf(all({ on_its_way: true }), { auto_deploy_paused_at: 5 })).toMatchObject({
    text: '1 change is not live',
    deploy: false,
  })
})

test('names are those of the forms', () => {
  expect(nameOf(change())).toBe('Port')
  expect(nameOf(change({ name: 'docker.user' }))).toBe('User')
  expect(nameOf(change({ kind: 'source', name: 'branch' }))).toBe('Branch')
  // An env var may have the name of a setting.
  expect(nameOf(change({ kind: 'env_var', name: 'port' }))).toBe('port')
  expect(nameOf(change({ name: 'newer_than_this' }))).toBe('newer_than_this')
})

test('values are words', () => {
  expect(valueOf(change(), null)).toBe('Nothing')
  expect(valueOf(change(), 3000)).toBe('3000')
  expect(valueOf(change(), true)).toBe('On')
  expect(valueOf(change({ name: 'cpu_milli' }), 1500)).toBe('1.5')
  expect(valueOf(change({ name: 'build' }), { kind: 'dockerfile', path: 'app/Dockerfile' })).toBe(
    'kind: dockerfile, path: app/Dockerfile',
  )
  expect(valueOf(change({ name: 'build' }), { kind: 'railpack' })).toBe('railpack')
  expect(valueOf(change(), [{ image: 'ghcr.io/acme/base', connection_id: 'con_1' }])).toBe(
    'ghcr.io/acme/base',
  )
  expect(valueOf(change(), [])).toBe('Nothing')
  // Only the API leaves out secrets, so an env var stands as it is.
  expect(valueOf(change({ kind: 'env_var', name: 'cpu_milli' }), '')).toBe('Empty')
})

test('a note says why there is no value', () => {
  const env = { kind: 'env_var', name: 'TOKEN', before: null, after: null } as const
  expect(noteOf(change())).toBeUndefined()
  expect(noteOf(change({ ...env, secret: true }))).toMatch(/secret/)
  expect(noteOf(change(env))).toMatch(/not kept here/)
  expect(noteOf(change({ ...env, before: 'a', after: 'a' }))).toMatch(/build/)
  expect(noteOf(change({ kind: 'volume', before: '/a', after: '/a' }))).toMatch(/text of this file/)
  expect(noteOf(change({ kind: 'volume', before: '/a', after: '/b' }))).toBeUndefined()
  const dockerfile = change({ name: 'dockerfile', before: null, after: null, secret: true })
  expect(noteOf(dockerfile)).toMatch(/passwords/)
  expect(noteOf(change({ name: 'patch', before: null, after: null }))).toMatch(/too long/)
})

test('the gaps are said', () => {
  expect(gapsOf(all())).toEqual([])
  const gaps = gapsOf(all({ hidden: 1, not_compared: ['A', 'B'], complete: false }))
  expect(gaps).toHaveLength(3)
  expect(gaps[0]).toBe('1 more is not shown, because of your role.')
  expect(gaps[1]).toContain('A, B')
})

test('who changed it', () => {
  const by = { actor_id: 'usr_1', actor_name: 'Ada', at: 1 }
  expect(whoOf({ ...by, actor_type: 'person' })).toBe('Ada')
  expect(whoOf({ ...by, actor_type: 'api_key' })).toBe('API key Ada')
  expect(whoOf({ ...by, actor_type: 'system', actor_name: null })).toBe('Podnest')
})
