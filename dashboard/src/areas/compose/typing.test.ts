import { expect, test } from 'vitest'
import { keyIn } from './typing'

/** `|` is where the cursor is, or two of them around what is marked. */
function press(key: string, shown: string) {
  const from = shown.indexOf('|')
  const text = shown.replaceAll('|', '')
  const last = shown.lastIndexOf('|')
  const insert = keyIn(key, text, from, last === from ? from : last - 1)
  return insert && text.slice(0, insert.from) + insert.text + text.slice(insert.to)
}

test('Enter keeps the indent of the line', () => {
  expect(press('Enter', 'a:\n    b: 1|\nc: 2')).toBe('a:\n    b: 1\n    \nc: 2')
  expect(press('Enter', 'a:\n  b|c|d')).toBe('a:\n  b\n  d')
  // In the middle of the indent, only what is before the cursor counts.
  expect(press('Enter', '  |  a')).toBe('  \n    a')
  expect(press('Enter', 'a:|')).toBeUndefined()
})

test('Tab adds two spaces, and moves several lines together', () => {
  expect(press('Tab', 'a:\n|b')).toBe('a:\n  b')
  expect(press('Tab', 'a |bc| d')).toBe('a   bc d')
  expect(press('Tab', 'a:\nb|: 1\n\nc: |2\nd')).toBe('a:\n  b: 1\n\n  c: 2\nd')
})

test('other keys are left to the browser', () => {
  expect(press('a', 'a|')).toBeUndefined()
  expect(press('Escape', 'a|')).toBeUndefined()
})
