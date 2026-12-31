import { expect, test } from 'vitest'
import { backupName, podnestOf, type Source, sourceName } from './data'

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
