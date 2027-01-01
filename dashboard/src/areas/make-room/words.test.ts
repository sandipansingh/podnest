import { expect, test } from 'vitest'
import { lastDid, numberIn } from './words'

test('a cleaning is told in one line', () => {
  const last = { at: 1, freed_bytes: 1536 * 1024 ** 2, versions: 2, used_percent: 71 }
  expect(lastDid(last)).toBe('1.5 GB more free, 2 old versions deleted, 71% full after it')
  expect(lastDid({ ...last, versions: 1, used_percent: null })).toBe(
    '1.5 GB more free, 1 old version deleted',
  )
})

test('only whole numbers in the range count', () => {
  expect(['1', ' 50 ', '7'].map((text) => numberIn(text, 1, 50))).toEqual([1, 50, 7])
  expect(['', '0', '51', '2.5', '-3', 'ten'].map((text) => numberIn(text, 1, 50))).toEqual(
    Array(6).fill(undefined),
  )
})
