import { expect, test } from 'vitest'
import type { Server, Service } from '../../api/schema'
import {
  addressOf,
  canBuildFor,
  commandFor,
  editOf,
  finds,
  newServerOf,
  otherKeyOf,
  runsOn,
  stateOf,
  waysTo,
  workOf,
} from './server'

const server: Server = {
  id: 'srv_1',
  team_id: null,
  name: 'Berlin',
  kind: 'ssh',
  host: '203.0.113.7',
  port: 22,
  username: 'root',
  roles: ['run', 'build'],
  builds_at_once: 1,
  status: 'online',
  last_seen_at: null,
}

test('each state has a word', () => {
  expect(stateOf('online')).toEqual({ word: 'Online', look: 'live' })
  expect(stateOf('ok').word).toBe('Online')
  expect(stateOf('offline')).toEqual({ word: 'Offline', look: 'failed' })
  expect(stateOf('waiting').word).toBe('Not checked')
  expect(stateOf('offline', true).word).toBe('Checking')
})

test('the address shows the port only if it is unusual', () => {
  expect(addressOf(server)).toBe('root@203.0.113.7')
  expect(addressOf({ ...server, port: 2222, username: 'ubuntu' })).toBe('ubuntu@203.0.113.7:2222')
  expect(addressOf({ ...server, host: '2001:db8::1', port: 2222 })).toBe('root@[2001:db8::1]:2222')
  expect(addressOf({ ...server, host: null })).toBeUndefined()
})

test('empty fields of a new server are left to the server', () => {
  const form = { name: 'Berlin', host: '203.0.113.7', port: '', username: '', private_key: '' }
  expect(newServerOf(form, 'team_1')).toEqual({
    team_id: 'team_1',
    name: 'Berlin',
    host: '203.0.113.7',
    port: null,
    username: null,
    via_id: null,
    private_key: null,
  })
  expect(newServerOf({ ...form, via_id: 'srv_2' }, null).via_id).toBe('srv_2')
})

test('a server is reached through one of its team that needs no other', () => {
  const ids = (team: string | null, id?: string) =>
    waysTo(
      [
        server,
        { ...server, id: 'srv_local', kind: 'local' },
        { ...server, id: 'srv_2', via_id: 'srv_1' },
        { ...server, id: 'srv_3' },
        { ...server, id: 'srv_4', team_id: 'team_1' },
      ],
      team,
      id,
    ).map((one) => one.id)
  expect(ids(null)).toEqual(['srv_1', 'srv_3'])
  expect(ids('team_1')).toEqual(['srv_4'])
  expect(ids(null, 'srv_3')).toEqual(['srv_1'])
  // Another server needs the direct way to it.
  expect(ids(null, 'srv_1')).toEqual([])
})

test('a key ends with a new line, because trimming the form took it away', () => {
  expect(newServerOf({ private_key: 'KEY' }, null).private_key).toBe('KEY\n')
})

test('only what changed is sent', () => {
  const same = { name: 'Berlin', host: '203.0.113.7', port: '22', username: 'root' }
  expect(editOf(server, same)).toBeUndefined()
  expect(editOf(server, { ...same, port: '2222' })).toEqual({ port: 2222 })
  expect(editOf(server, { ...same, builds_at_once: '1' })).toBeUndefined()
  expect(editOf(server, { ...same, builds_at_once: '3' })).toEqual({ builds_at_once: 3 })
  expect(editOf(server, { ...same, via_id: '' })).toBeUndefined()
  expect(editOf(server, { ...same, via_id: 'srv_2' })).toEqual({ via_id: 'srv_2' })
  const behind = { ...server, via_id: 'srv_2' }
  expect(editOf(behind, { ...same, via_id: '' })).toEqual({ via_id: '' })
  const limits = { ...server, build_memory_mb: 3000 }
  expect(editOf(limits, { ...same, build_memory_mb: '3000', build_minutes: '' })).toBeUndefined()
  // An empty field goes back to what Podnest chooses.
  expect(editOf(limits, { ...same, build_memory_mb: '', build_minutes: '90' })).toEqual({
    build_memory_mb: null,
    build_minutes: 90,
  })
  // Podnest's own server has only a name in the form.
  expect(editOf({ ...server, host: null }, { name: 'Home' })).toEqual({ name: 'Home' })
})

test('the boxes for what a server does become its roles', () => {
  const both = { name: 'Berlin', has_roles: '1', role_run: 'on', role_build: 'on' }
  expect(editOf(server, both)).toBeUndefined()
  expect(editOf({ ...server, roles: ['build', 'run'] }, both)).toBeUndefined()
  expect(editOf(server, { ...both, role_run: undefined })).toEqual({ roles: ['build'] })
  expect(workOf(server)).toBe('Runs and builds apps')
  expect(workOf({ ...server, roles: ['build'] })).toBe('Builds apps')
})

test('an app is built on another server of its team', () => {
  expect(canBuildFor(server, 'team_1', 'srv_local')).toBe(true)
  expect(canBuildFor(server, 'team_1', 'srv_1')).toBe(false)
  expect(canBuildFor({ ...server, team_id: 'team_2' }, 'team_1', 'srv_local')).toBe(false)
  expect(canBuildFor({ ...server, roles: ['run'] }, 'team_1', 'srv_local')).toBe(false)
  expect(canBuildFor({ ...server, kind: 'local' }, 'team_1', 'srv_2')).toBe(false)
})

test('the command keeps the key inside its quotes', () => {
  expect(commandFor("ssh-ed25519 AAAA pod'nest\n")).toContain("echo 'ssh-ed25519 AAAA podnest' >>")
})

test('a server is found by its name or address', () => {
  expect(finds(server, ' ber ')).toBe(true)
  expect(finds(server, '113.7')).toBe(true)
  expect(finds(server, '')).toBe(true)
  expect(finds(server, 'paris')).toBe(false)
})

test('a server lists its own services and the copies it runs', () => {
  const service = (id: string, server_id: string, copies_on?: string[]) =>
    ({ id, server_id, copies_on }) as Service
  const all = [service('own', 'srv_1'), service('copy', 'srv_2', ['srv_1']), service('no', 'srv_2')]
  const found = runsOn('srv_1', all).map((one) => [one.service.id, one.copy])
  expect(found).toEqual([
    ['own', false],
    ['copy', true],
  ])
})

test('a key is only sent if the person has one', () => {
  expect(otherKeyOf({})).toEqual({ private_key: null, remove_old: false })
  expect(otherKeyOf({ private_key: 'typed, then not wanted', remove_old: 'on' })).toEqual({
    private_key: null,
    remove_old: true,
  })
  expect(otherKeyOf({ own: 'on', private_key: 'KEY' }).private_key).toBe('KEY\n')
})

test('what uses the most comes first, and what is not measured last', () => {
  const all = ['quiet', 'light', 'heavy'].map((id) => ({ id, server_id: 'srv_1' }) as Service)
  const usage = (service_id: string, memory_bytes: number) => ({
    service_id,
    at: 1,
    cpu_milli: 1,
    memory_bytes,
  })
  const found = runsOn('srv_1', all, [usage('heavy', 9), usage('light', 2)])
  expect(found.map((one) => [one.service.id, one.usage?.memory_bytes])).toEqual([
    ['heavy', 9],
    ['light', 2],
    ['quiet', undefined],
  ])
})
