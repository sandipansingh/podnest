import { expect, test } from 'vitest'
import { gbOf, mbOf, shareOf } from './size'

test('a size is written in GB and saved in MB', () => {
  expect(mbOf('10')).toBe(10 * 1024)
  expect(mbOf('0.5')).toBe(512)
  expect(mbOf('0,5')).toBe(512)
  expect(mbOf(' 2 ')).toBe(2048)
  expect(gbOf(10 * 1024)).toBe('10')
  expect(gbOf(512)).toBe('0.5')
  expect(mbOf(gbOf(500))).toBe(500)
})

test('what is not a size is not saved', () => {
  for (const text of ['', '0', '-1', 'ten', '0.0001', '1e3']) expect(mbOf(text)).toBeUndefined()
})

test('the bar is never longer than its box', () => {
  expect(shareOf(512 * 1024 ** 2, 1024)).toBe(50)
  expect(shareOf(5 * 1024 ** 3, 1024)).toBe(100)
})
