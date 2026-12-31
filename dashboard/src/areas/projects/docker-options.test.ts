import { expect, test } from 'vitest'
import { linesOf, type Options, optionsOf } from './docker-options'

const full: Options = {
  user: '1000:node',
  working_dir: '/app',
  shm_mb: 128,
  tmpfs: { '/run': 8, '/tmp': 64 },
  read_only: true,
  init: true,
  stop_signal: 'SIGINT',
  stop_seconds: 60,
  ulimits: { nofile: { soft: 1024, hard: -1 }, nproc: { soft: 100, hard: 100 } },
  sysctls: { 'net.ipv4.ip_local_port_range': '1024 65000' },
  hosts: { 'old.example.com': '10.1.2.3' },
  drop_rights: true,
  keep_rights: ['CHOWN', 'NET_BIND_SERVICE'],
}

test('what is saved comes back the same from the form', () => {
  const { tmpfs, ulimits, sysctls, hosts, keep_rights } = linesOf(full)
  expect(tmpfs).toBe('/run 8\n/tmp 64')
  expect(ulimits).toBe('nofile 1024 -1\nnproc 100')
  expect(sysctls).toBe('net.ipv4.ip_local_port_range=1024 65000')
  const form = {
    user: '1000:node',
    working_dir: '/app',
    shm_mb: '128',
    read_only: 'on',
    init: 'on',
    stop_signal: 'SIGINT',
    stop_seconds: '60',
    drop_rights: 'on',
    ...{ tmpfs, ulimits, sysctls, hosts, keep_rights },
  }
  expect(optionsOf(form)).toEqual(full)
})

test('an empty form is no options at all', () => {
  expect(optionsOf({ user: '', tmpfs: '', hosts: '\n' })).toEqual({})
})

test('rights to keep only count when the others are taken away', () => {
  expect(optionsOf({ keep_rights: 'CHOWN' })).toEqual({})
})

test('a line that cannot be read names its field', () => {
  const field = (form: Record<string, string>) => {
    try {
      return optionsOf(form)
    } catch (error) {
      return (error as { field?: string }).field
    }
  }
  expect(field({ tmpfs: '/tmp' })).toBe('tmpfs')
  expect(field({ tmpfs: '/tmp many' })).toBe('tmpfs')
  expect(field({ ulimits: 'nofile' })).toBe('ulimits')
  expect(field({ sysctls: 'net.core.somaxconn' })).toBe('sysctls')
  expect(field({ hosts: 'only-a-name' })).toBe('hosts')
  expect(field({ hosts: 'a 10.0.0.1\na 10.0.0.2' })).toBe('hosts')
})
