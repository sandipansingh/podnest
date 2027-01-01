import { expect, test } from 'vitest'
import { find, opensSearch } from './find'

const names = (all: string[], text: string, most = 8) =>
  find(
    all.map((title) => ({ title })),
    text,
    most,
  ).map(({ title }) => title)

test('the exact name comes first, however many others begin with it', () => {
  const all = [...Array.from({ length: 8 }, (_, at) => `api-${at + 1}`), 'api']
  expect(names(all, 'api')[0]).toBe('api')
  expect(names(all, ' API ')).toHaveLength(8)
})

test('then the start of the name, the start of a word and the rest, short ones first', () => {
  const all = ['My shop', 'workshop', 'shop-worker', 'old-shop', 'shops', 'Blog']
  expect(names(all, 'shop')).toEqual(['shops', 'shop-worker', 'My shop', 'old-shop', 'workshop'])
  expect(names(['Наш магазин', 'супермагазин'], 'магазин')).toEqual(['Наш магазин', 'супермагазин'])
})

test('without a text everything stays in its order', () => {
  expect(names(['long name', 'b', 'a'], ' ', 2)).toEqual(['long name', 'b'])
})

test('the search opens with Ctrl or Cmd and K, also on a keyboard with other letters', () => {
  const key = (more: Partial<KeyboardEvent>) =>
    opensSearch({ ctrlKey: true, metaKey: false, key: 'k', code: 'KeyK', ...more } as KeyboardEvent)
  expect(key({})).toBe(true)
  expect(key({ ctrlKey: false, metaKey: true, key: 'K' })).toBe(true)
  expect(key({ key: 'л' })).toBe(true)
  // On Dvorak, K is where others have V, and the key at the place of K writes a T.
  expect(key({ key: 'k', code: 'KeyV' })).toBe(true)
  expect(key({ key: 't', code: 'KeyK' })).toBe(false)
  expect(key({ ctrlKey: false })).toBe(false)
})
