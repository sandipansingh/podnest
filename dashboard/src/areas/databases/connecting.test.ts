import { expect, test } from 'vitest'
import type { Service } from '../../api/schema'
import { canConnect, chosen, hasAddress } from './connecting'

const variables = [
  { part: 'url' as const, name: 'DATABASE_URL' },
  { part: 'host' as const, name: 'DATABASE_HOST' },
]

test('only what is ticked is asked for, under the typed name', () => {
  const form = new FormData()
  form.set('name-url', 'DATABASE_URL')
  form.set('gets-host', 'on')
  form.set('name-host', ' PGHOST ')
  expect(chosen(form, variables)).toEqual([{ part: 'host', name: 'PGHOST' }])
})

test('a file has no address, and a database is no app', () => {
  const of = (kind: string, is_file?: boolean) =>
    ({ kind, database: is_file === undefined ? undefined : { is_file } }) as Service
  expect(hasAddress(of('database', false))).toBe(true)
  expect(hasAddress(of('database', true))).toBe(false)
  expect(hasAddress(of('app'))).toBe(false)
  expect([of('app'), of('compose'), of('template'), of('database', false)].map(canConnect)).toEqual(
    [true, true, false, false],
  )
})
