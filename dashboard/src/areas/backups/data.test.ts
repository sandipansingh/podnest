import { expect, test } from 'vitest'
import { type Source, sourceName } from './data'

test('a deleted app is not shown as Podnest itself', () => {
  const sources = new Map([['svc_1', { label: 'db (Shop)' } as Source]])
  expect(sourceName('svc_1', sources)).toBe('db (Shop)')
  expect(sourceName('svc_2', sources)).toBe('Something that was deleted')
  expect(sourceName(null, sources)).toBe('Podnest itself')
})
