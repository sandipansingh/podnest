import { expect, test, vi } from 'vitest'
import { everyPage, type Source, sourceName } from './data'

test('a long list is read to its end', async () => {
  const pages = new Map<string | undefined, { items: number[]; next?: string | null }>([
    [undefined, { items: [1, 2], next: 'b' }],
    ['b', { items: [3], next: null }],
  ])
  const load = vi.fn(async (after?: string) => pages.get(after) ?? { items: [] })
  expect(await everyPage(load)).toEqual([1, 2, 3])
  expect(load).toHaveBeenCalledTimes(2)
})

test('a deleted app is not shown as Podnest itself', () => {
  const sources = new Map([['svc_1', { label: 'db (Shop)' } as Source]])
  expect(sourceName('svc_1', sources)).toBe('db (Shop)')
  expect(sourceName('svc_2', sources)).toBe('Something that was deleted')
  expect(sourceName(null, sources)).toBe('Podnest itself')
})
