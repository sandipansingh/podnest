import { describe, expect, test } from 'vitest'
import { type Item, startingWith, stepFrom } from './choices'

const files = import.meta.glob<string>(['../**/*.tsx', '!./Dropdown.tsx'], {
  query: '?raw',
  import: 'default',
  eager: true,
})

const item = (text: string, off = false): Item => ({ index: 0, text, off })
const items = [
  item('Choose one', true),
  item('GitHub'),
  item('GitLab', true),
  item('Gitea'),
  item('Forgejo'),
]

describe('going through the choices', () => {
  test('skips what cannot be chosen, and stays at the ends', () => {
    expect(stepFrom(items, 1, 1)).toBe(3)
    expect(stepFrom(items, 3, -1)).toBe(1)
    expect(stepFrom(items, 1, -1)).toBe(1)
    expect(stepFrom(items, 4, 1)).toBe(4)
  })
  test('finds the first and the last', () => {
    expect(stepFrom(items, -1, 1)).toBe(1)
    expect(stepFrom(items, items.length, -1)).toBe(4)
  })
  test('stays outside if nothing can be chosen', () => {
    expect(stepFrom([item('None', true)], -1, 1)).toBe(-1)
  })
})

describe('typing the start of a choice', () => {
  test('one letter goes to the next with it, and around', () => {
    expect(startingWith(items, 1, 'g')).toBe(3)
    expect(startingWith(items, 3, 'g')).toBe(1)
  })
  test('more letters stay at a choice that still fits', () => {
    expect(startingWith(items, 1, 'gi')).toBe(1)
    expect(startingWith(items, 1, 'gite')).toBe(3)
  })
  test('what is not there changes nothing', () => {
    expect(startingWith(items, 1, 'x')).toBe(1)
    expect(startingWith(items, 1, 'choose')).toBe(1)
  })
})

test("no page opens the browser's own menu, suggestions or calendar", () => {
  const own = /<(select|datalist)[\s>]|type="(date|datetime-local|month|week)"/
  const wrong = Object.entries(files).filter(([, text]) => own.test(text))
  expect(wrong.map(([file]) => file)).toEqual([])
})
