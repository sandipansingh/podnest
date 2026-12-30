import { expect, test } from 'vitest'
import { readAll } from './data'

test('reads every page of a list', async () => {
  const pages: Record<string, { items: number[]; next?: string | null }> = {
    '': { items: [1, 2], next: 'b' },
    b: { items: [3], next: 'c' },
    c: { items: [], next: null },
  }
  const asked: (string | undefined)[] = []
  const all = await readAll(async (after) => {
    asked.push(after)
    return pages[after ?? '']!
  })
  expect(all).toEqual([1, 2, 3])
  expect(asked).toEqual([undefined, 'b', 'c'])
})
