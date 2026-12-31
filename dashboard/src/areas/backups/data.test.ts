import { expect, test } from 'vitest'
import {
  backupName,
  mayDownload,
  mayLoad,
  mayMove,
  mayPlan,
  podnestOf,
  type Source,
  sourceName,
  targetsOf,
} from './data'

test('a backup still says what it was made from after that is gone', () => {
  const sources = new Map([['svc_1', { label: 'db (Shop)' } as Source]])
  expect(backupName({ service_id: 'svc_1', made_from: 'db' }, sources)).toBe('db (Shop)')
  expect(backupName({ service_id: 'svc_2', made_from: 'old-db' }, sources)).toBe('old-db (deleted)')
  expect(backupName({ service_id: null, made_from: 'old-db' }, sources)).toBe('old-db (deleted)')
  expect(backupName({ service_id: null, of_podnest: true }, sources)).toBe('Podnest itself')
  expect(backupName({ service_id: null }, sources)).toBe('Something that was deleted')
})

test('a deleted app is not shown as Podnest itself', () => {
  const sources = new Map([['svc_1', { label: 'db (Shop)' } as Source]])
  expect(sourceName('svc_1', sources)).toBe('db (Shop)')
  expect(sourceName('svc_2', sources)).toBe('Something that was deleted')
  expect(sourceName(null, sources)).toBe('Podnest itself')
})

test('Podnest itself belongs to the team that was made first', () => {
  expect(podnestOf([{ id: 'team_02' }, { id: 'team_01' }, { id: 'team_03' }]).team_id).toBe(
    'team_01',
  )
})

test('data goes only into something of the same kind in the same team', () => {
  const source = (id: string, kind: string, team_id: string, engine?: string) =>
    [id, { id, kind, team_id, engine, name: id, label: id } as Source] as const
  const sources = new Map([
    source('pg', 'database', 'a', 'postgres'),
    source('pg2', 'database', 'a', 'postgres'),
    source('theirs', 'database', 'b', 'postgres'),
    source('mysql', 'database', 'a', 'mysql'),
    source('file', 'database', 'a', 'sqlite'),
    source('blog', 'app', 'a'),
    source('shop', 'compose', 'a'),
  ])
  const from = (id: string) => targetsOf(sources, sources.get(id), 'a').map((one) => one.id)
  expect(from('pg')).toEqual(['pg2'])
  expect(from('mysql')).toEqual([])
  expect(from('blog')).toEqual(['shop'])
  // What a removed service was is not known, so the server decides.
  expect(from('gone')).toEqual(['pg', 'pg2', 'mysql', 'blog', 'shop'])
})

test('taking an app offline and moving data need more than the right to backups', () => {
  const app = { id: 'blog', kind: 'app', team_id: 'a' } as Source
  const db = { id: 'pg', kind: 'database', team_id: 'a' } as Source
  const only =
    (...given: string[]) =>
    (permission: string) =>
      given.includes(permission)
  expect(mayPlan(only('backups.create'), 'create', db)).toBe(true)
  expect(mayPlan(only('backups.create'), 'create', app)).toBe(false)
  expect(mayPlan(only('backups.create', 'services.restart'), 'create', app)).toBe(true)
  expect(mayMove(only('backups.restore'), db)).toBe(false)
  expect(mayMove(only('backups.restore', 'databases.update'), db)).toBe(true)
  expect(mayMove(only('backups.restore', 'databases.update'), app)).toBe(false)
  expect(mayMove(only('backups.restore', 'databases.update'), { team_id: 'a' })).toBe(false)
  expect(mayDownload(only('backups.restore'), db)).toBe(false)
  expect(mayDownload(only('backups.restore', 'databases.update'), db)).toBe(true)
  expect(mayDownload(only('backups.restore', 'databases.update'), app)).toBe(false)
  expect(mayDownload(only('backups.restore', 'volumes.update'), app)).toBe(true)
  expect(mayDownload(only('backups.restore', 'volumes.update'), { team_id: 'a' })).toBe(false)
  expect(mayLoad(only('backups.create'), db)).toBe(false)
  expect(mayLoad(only('backups.create', 'databases.update'), db)).toBe(true)
  expect(mayLoad(() => true, app)).toBe(false)
  expect(mayLoad(() => true, { ...db, engine: 'sqlite' })).toBe(false)
})
