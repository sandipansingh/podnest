import { expect, test } from 'vitest'
import {
  backupName,
  mayDownload,
  mayLoad,
  mayMove,
  mayPlan,
  only,
  podnestOf,
  type Source,
  sourceName,
  storeFor,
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

test('the first place that works is chosen, unless a person chose another', () => {
  const [broken, works, second] = [
    { id: 'sto_1', problem: 'No such folder.' },
    { id: 'sto_2', problem: null },
    { id: 'sto_3' },
  ]
  expect(storeFor([broken, works, second], undefined)).toBe(works)
  expect(storeFor([broken, works, second], 'sto_1')).toBe(broken)
  expect(storeFor([broken], 'sto_9')).toBe(broken)
  expect(storeFor([], undefined)).toBeUndefined()
})

test('a deleted app is not shown as Podnest itself', () => {
  const sources = new Map([['svc_1', { label: 'db (Shop)' } as Source]])
  expect(sourceName({ service_id: 'svc_1' }, sources)).toBe('db (Shop)')
  expect(sourceName({ service_id: 'svc_2' }, sources)).toBe('Something that was deleted')
  expect(sourceName({ service_id: null }, sources)).toBe('Podnest itself')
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
  const having =
    (...given: string[]) =>
    (permission: string) =>
      given.includes(permission)
  expect(mayPlan(having('backups.create'), 'create', db)).toBe(true)
  expect(mayPlan(having('backups.create'), 'create', app)).toBe(false)
  expect(mayPlan(having('backups.create', 'services.restart'), 'create', app)).toBe(true)
  expect(mayMove(having('backups.restore'), db)).toBe(false)
  expect(mayMove(having('backups.restore', 'databases.update'), db)).toBe(true)
  expect(mayMove(having('backups.restore', 'databases.update'), app)).toBe(false)
  expect(mayMove(having('backups.restore', 'databases.update'), { team_id: 'a' })).toBe(false)
  expect(mayDownload(having('backups.restore'), db)).toBe(false)
  expect(mayDownload(having('backups.restore', 'databases.update'), db)).toBe(true)
  expect(mayDownload(having('backups.restore', 'databases.update'), app)).toBe(false)
  expect(mayDownload(having('backups.restore', 'volumes.update'), app)).toBe(true)
  const part = only({ ...app, kind: 'compose' }, 'db')
  expect(mayDownload(having('backups.restore', 'volumes.update'), part)).toBe(true)
  expect(mayDownload(having('backups.restore', 'volumes.update'), { team_id: 'a' })).toBe(false)
  expect(mayLoad(having('backups.create'), db)).toBe(false)
  expect(mayLoad(having('backups.create', 'databases.update'), db)).toBe(true)
  expect(mayLoad(having('backups.create', 'databases.update'), part)).toBe(false)
  expect(mayLoad(having('backups.create', 'services.update'), part)).toBe(true)
  expect(mayLoad(() => true, app)).toBe(false)
  expect(mayLoad(() => true, { ...db, engine: 'sqlite' })).toBe(false)
})

test('a database inside a project is named, and needs no right to stop the project', () => {
  const shop = { id: 's', kind: 'compose', team_id: 'a', name: 'shop', label: 'shop (Web)' }
  const more = [
    { ...shop, id: 'copy', kind: 'template' },
    { ...shop, id: 'blog', kind: 'app' },
    { ...shop, id: 'pg', kind: 'database', engine: 'postgres' },
  ]
  const sources = new Map([shop, ...more].map((one) => [one.id, one as Source]))
  const db = only(shop as Source, 'db')
  expect(db.name).toBe('db in shop')
  expect(sourceName({ service_id: 's', part: 'db' }, sources)).toBe('db in shop (Web)')
  expect(backupName({ service_id: 's', part: 'db' }, sources)).toBe('db in shop (Web)')
  const gone = { service_id: null, made_from: 'old', part: 'db' }
  expect(backupName(gone, sources)).toBe('db in old (deleted)')
  const can = (permission: string) => permission === 'backups.create'
  expect(mayPlan(can, 'create', db)).toBe(true)
  expect(mayPlan(can, 'create', shop as Source)).toBe(false)
  expect(mayMove((permission) => permission !== 'services.update', db)).toBe(false)
  // Only a project has databases inside.
  expect(targetsOf(sources, db, 'a', 'db').map(({ id }) => id)).toEqual(['copy'])
  expect(targetsOf(sources, undefined, 'a', 'db').map(({ id }) => id)).toEqual(['s', 'copy'])
  expect(mayLoad(() => true, db)).toBe(true)
})
